use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{BackendLaunchResult, PlatformScope};
use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseRequest, TreeCloseStatus};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::LinuxLaunchInputs;
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;
use wefton_isolation_backends::linux_bubblewrap::{SecretEnvBinding, with_launch_inputs};
use wefton_isolation_backends::secret_env_launch;

use super::fakes::{OutputStdio, Ports, fake_process};
use super::fixtures::{admissions, bind_data_dir, deadline, spawn_request};
use super::helpers::{
    assert_no_leak, backend_with_secret, count_occurrences, credential_store, fd_count_settled,
    force_no_nest, guard_real_bwrap, launch_context, leak_forms, parse_one, random_secret,
    require_real_bwrap, save_secret, temp_dir, test_uid,
};

#[test]
fn rt3_channel_cleanup() {
    if crate::run_in_isolated_process("rt3_secret_env::cases_b::rt3_channel_cleanup") {
        return;
    }
    let dir = temp_dir("a9-store");
    let scratch = temp_dir("a9-scratch");
    let snapshot = || {
        let mut names: Vec<String> = std::fs::read_dir(&scratch)
            .expect("scratch is readable")
            .map(|entry| {
                entry
                    .expect("scratch entry is readable")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    assert!(snapshot().is_empty());
    let context = launch_context("rt3-a9");
    let store = credential_store(&dir, &context);
    let secret = random_secret();
    let reference = save_secret(&store, &context, secret.as_bytes());
    let parse = || parse_one(&reference);

    let assert_closed_after = |label: &str, ops: &dyn Fn()| {
        for attempt in 0..3 {
            let before = fd_count_settled();
            ops();
            for _ in 0..25 {
                if fd_count_settled() == before {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if attempt == 2 {
                assert_eq!(fd_count_settled(), before, "{label}: descriptor left open");
            }
        }
    };

    assert_closed_after("write-complete closes the channel", &|| {
        let payload = secret_env_launch::resolve_secret_env(&parse(), &store, &context)
            .unwrap_or_else(|error| panic!("resolve: {error:?}"));
        let state = payload.inspect_for_tests();
        assert!(state.write_closed);
        assert!(state.buffer_zeroed);
        assert!(state.read_open);
        drop(payload);
    });
    assert!(snapshot().is_empty());

    assert_closed_after("spawn failure closes the channel", &|| {
        let data = temp_dir("a9-data");
        let mut request = spawn_request();
        bind_data_dir(&mut request, &data);
        let process = Arc::new(fake_process(false, request.scope.clone()));
        let backend = backend_with_secret(
            process.clone(),
            Ports {
                helper: "/bin/bwrap".to_string(),
                runtime: "/guest/rt".to_string(),
                workspace: None,
            },
            credential_store(&dir, &context),
            parse(),
            context.clone(),
            &request,
        );
        assert!(matches!(
            backend.spawn(&request),
            BackendLaunchResult::Refused(_)
        ));
    });
    assert!(snapshot().is_empty());

    assert_closed_after("drop closes the channel", &|| {
        let payload = secret_env_launch::resolve_secret_env(&parse(), &store, &context)
            .unwrap_or_else(|error| panic!("resolve: {error:?}"));
        assert!(payload.inspect_for_tests().read_open);
        drop(payload);
    });

    let unknown: String = {
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).expect("random bytes are available");
        raw.iter().map(|byte| format!("{byte:02X}")).collect()
    };
    let unknown = format!("WEFTON_SAVED_API_{unknown}");
    let two = SecretEnvSpec::parse(
        &[
            ("OPENROUTER_API_KEY", reference.as_str()),
            ("SECOND_KEY", unknown.as_str()),
        ],
        &ChildEnvironment::new(),
    )
    .unwrap_or_else(|error| panic!("parse: {error:?}"));
    assert_closed_after(
        "resolve failure after a prior secret closes everything",
        &|| {
            let error = secret_env_launch::resolve_secret_env(&two, &store, &context)
                .expect_err("second ref must not resolve");
            assert_eq!(error.env_name, "SECOND_KEY");
            assert_no_leak("resolve refusal", &format!("{error:?}"), &secret);
            assert!(
                !format!("{error:?}").contains(&unknown),
                "resolve refusal names no ref text"
            );
        },
    );
    assert!(snapshot().is_empty());
    assert!(snapshot().is_empty());
}
fn child_cmdlines(pid: u32) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut stack = vec![pid];
    let mut seen = std::collections::HashSet::new();
    while let Some(current) = stack.pop() {
        if !seen.insert(current) || out.len() > 64 {
            continue;
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{current}/cmdline"))
            && !cmdline.is_empty()
        {
            out.push(cmdline);
        }
        if let Ok(tasks) = std::fs::read_dir(format!("/proc/{current}/task")) {
            for task in tasks.flatten() {
                if let Ok(list) = std::fs::read_to_string(task.path().join("children")) {
                    for child in list.split_whitespace() {
                        if let Ok(number) = child.parse::<u32>() {
                            stack.push(number);
                        }
                    }
                }
            }
        }
    }
    out
}
fn find_bwrap() -> PathBuf {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join("bwrap");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("BLOCKED: bwrap is missing from PATH; the row cannot proceed without it");
}
#[test]
fn real_iso_rt3_real_bwrap_delivers_without_argv() {
    if crate::run_with_real_helper(
        "rt3_secret_env::cases_b::real_iso_rt3_real_bwrap_delivers_without_argv",
        "WEFTON_RT3_SUPERVISED_CHILD",
    ) {
        return;
    }
    let bwrap = find_bwrap();
    if guard_real_bwrap(&bwrap, force_no_nest(), require_real_bwrap()) {
        return;
    }
    let version = std::process::Command::new(&bwrap)
        .arg("--version")
        .output()
        .expect("bwrap --version runs");
    assert!(
        version.status.success(),
        "bwrap --version fails: {}",
        String::from_utf8_lossy(&version.stderr)
    );
    let version_text = String::from_utf8_lossy(&version.stdout).into_owned();
    assert!(!version_text.trim().is_empty(), "bwrap reports a version");
    eprintln!("rt3-a5 bwrap: {}", version_text.trim());

    let store_dir = temp_dir("a5-store");
    let workspace_root = temp_dir("a5-ws");
    let workspace = std::fs::canonicalize(&workspace_root).expect("workspace canonicalizes");
    let script = workspace.join("run.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintenv OPENROUTER_API_KEY\nsleep 60\n",
    )
    .expect("script is writable");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("script is executable");
    }

    let context = launch_context("rt3-a5");
    let store = credential_store(&store_dir, &context);
    let secret = random_secret();
    let reference = save_secret(&store, &context, secret.as_bytes());
    let spec = parse_one(&reference);

    let real_scope = PlatformScope {
        os: "linux".to_string(),
        user_identity: test_uid(),
        data_dir_identity: workspace.to_string_lossy().into_owned(),
        project_id: Some("project-rt3".to_string()),
    };
    let mut request = spawn_request();
    request.scope = real_scope.clone();
    request.work.scope = real_scope.clone();
    request.version.scope = real_scope.clone();
    request.lease.scope = real_scope.clone();
    request.policy.scope = real_scope.clone();
    request.work.project_id = "project-rt3".to_string();

    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    let scoped = supervisor
        .with_launch_cancellation(&request.cancel_ref, Arc::new(AtomicBool::new(false)))
        .expect("scoped process owner is available");
    let output = Arc::new(OutputStdio {
        output: Arc::new(Mutex::new(String::new())),
        done: Arc::new(AtomicBool::new(false)),
        stderr: Arc::new(Mutex::new(String::new())),
        stderr_done: Arc::new(AtomicBool::new(false)),
        secret: secret.clone(),
    });
    let backend = with_launch_inputs(
        scoped.clone(),
        LinuxLaunchInputs {
            admissions: admissions(&request),
            profiles: Arc::new(Ports {
                helper: bwrap.to_string_lossy().into_owned(),
                runtime: script.to_string_lossy().into_owned(),
                workspace: Some(workspace.clone()),
            }),
            executables: Arc::new(Ports {
                helper: bwrap.to_string_lossy().into_owned(),
                runtime: script.to_string_lossy().into_owned(),
                workspace: Some(workspace.clone()),
            }),
            authorization: Arc::new(Ports {
                helper: bwrap.to_string_lossy().into_owned(),
                runtime: script.to_string_lossy().into_owned(),
                workspace: Some(workspace.clone()),
            }),
            stdio: output.clone(),
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w")
    .with_secret_env(SecretEnvBinding {
        spec,
        credentials: Arc::new(store),
        context,
    });

    let started = match backend.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        other => panic!("real bwrap launch must start: {other:?}"),
    };
    let root_pid = started.tree.root_pid;
    let close_cancel = TreeCloseRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        tree: started.tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: "rt3-a5".to_string(),
        deadline: deadline("op-a5-close"),
        cancel_ref: request.cancel_ref.clone(),
    };

    struct CancelOnDrop<'a> {
        owner: &'a dyn ProcessPort,
        request: &'a TreeCloseRequest,
        armed: bool,
    }
    impl Drop for CancelOnDrop<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = self.owner.close_tree(self.request);
            }
        }
    }
    let mut cleanup = CancelOnDrop {
        owner: scoped.as_ref(),
        request: &close_cancel,
        armed: true,
    };
    assert!(root_pid > 1, "bwrap child has a pid");

    let mut seen = false;
    for _ in 0..200 {
        let text = output
            .output
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if text.lines().any(|line| line == secret) {
            seen = true;
            break;
        }
        if output.done.load(Ordering::Acquire) && output.stderr_done.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if !seen {
        let closed = scoped.close_tree(&close_cancel);
        let text = output
            .output
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let alive = std::path::Path::new(&format!("/proc/{root_pid}")).exists();
        for _ in 0..100 {
            if output.stderr_done.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let stderr = output
            .stderr
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        panic!(
            "the sandbox child never printed the delivered value (captured {} bytes in {} lines, child alive: {alive}, close ok: {}, sanitized stderr: {stderr})",
            text.len(),
            text.lines().count(),
            closed.is_ok()
        );
    }

    let cmdlines = child_cmdlines(root_pid);
    assert!(
        !cmdlines.is_empty(),
        "the live bwrap child has a readable cmdline"
    );
    for cmdline in &cmdlines {
        for form in leak_forms(&secret) {
            assert_eq!(
                count_occurrences(cmdline, form.as_bytes()),
                0,
                "a child cmdline leaks a secret form"
            );
        }
    }

    let close = scoped
        .close_tree(&close_cancel)
        .unwrap_or_else(|error| panic!("close_tree: {error:?}"));
    assert!(
        matches!(
            close.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        ),
        "close verifies death: {:?}",
        close.status
    );
    cleanup.armed = false;
    for _ in 0..200 {
        if output.done.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(output.done.load(Ordering::Acquire), "stdout ends at close");
    let text = output
        .output
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    assert_eq!(text.lines().count(), 1, "the child prints exactly one line");
    assert!(
        text.trim_end() == secret,
        "the printed line is the delivered value"
    );
}
