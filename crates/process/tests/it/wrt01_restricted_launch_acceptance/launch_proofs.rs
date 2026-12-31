//! Launch proofs and pre-spawn refusals: child report, tree kill, console cwd, token and job checks.
use super::child_probes::interactive_access;
use super::*;

// ---- parent side ----------------------------------------------------------------------------

/// (1) + (6): the child reports Low, restricted, exactly the planned SIDs, not an AppContainer,
/// in the job, on its own desktop; only the three stdio pipes reached it (an inheritable file
/// and an inheritable pipe pair held open across the spawn did not).
#[test]
fn restricted_child_reports_planned_token_own_desktop_and_three_pipes() {
    let _serial = serial();
    let dir = workdir("report");
    let sentinel_name = format!("sentinel-{}.txt", std::process::id());
    let sentinel_path = dir.path().join(&sentinel_name);
    std::fs::write(&sentinel_path, b"sentinel").unwrap();
    let inherit = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor: std::ptr::null_mut(),
        inherit: 1,
    };
    let file = unsafe {
        CreateFileW(
            wide(&sentinel_path.to_string_lossy()).as_ptr(),
            0x8000_0000,
            7,
            &inherit,
            3,
            0x80,
            std::ptr::null_mut(),
        )
    };
    assert!(
        !file.is_null() && file as isize != -1,
        "inheritable sentinel file"
    );
    let (mut pipe_read, mut pipe_write) = (std::ptr::null_mut(), std::ptr::null_mut());
    assert_ne!(
        unsafe { CreatePipe(&mut pipe_read, &mut pipe_write, &inherit, 0) },
        0
    );

    let mut desktops = Vec::new();
    for login in [true, false] {
        let plan = plan(login);
        let running = launch(
            restricted_job(),
            &plan,
            &child_request(
                "report",
                dir.path().to_path_buf(),
                &[("WRT01_SENTINEL", sentinel_name.as_str())],
            ),
        );
        let pid = owned_process_id(&running.child);
        assert!(
            running.job().member_pids().unwrap().contains(&pid),
            "the root is a member of its job"
        );
        let line = running.line("WRT01 restricted=");
        assert_eq!(field(&line, "restricted"), "1", "{line}");
        assert_eq!(field(&line, "integrity"), "4096", "{line}");
        assert_eq!(field(&line, "appcontainer"), "0", "{line}");
        assert_eq!(field(&line, "in_job"), "1", "{line}");
        let mut planned = plan.restricting_sids();
        planned.sort();
        assert_eq!(field(&line, "sids"), planned.join(","), "{line}");
        assert_eq!(planned.len(), if login { 6 } else { 5 });
        let station = field(&line, "station");
        let desktop = field(&line, "desktop");
        assert!(
            !station.is_empty() && !station.eq_ignore_ascii_case("WinSta0"),
            "{line}"
        );
        assert!(
            desktop.starts_with(&format!("wefton-rt-{}-", std::process::id())),
            "{line}"
        );
        assert_eq!(field(&line, "console"), "1", "{line}");
        assert_eq!(field(&line, "pipes"), "3", "{line}");
        assert_eq!(field(&line, "std_pipes"), "1", "{line}");
        assert_eq!(field(&line, "sentinel"), "0", "{line}");
        // Never a handle to the owner's interactive station or its desktops.
        assert_eq!(field(&line, "winsta0"), "0", "{line}");
        assert_eq!(field(&line, "default_desktop"), "0", "{line}");
        assert_eq!(field(&line, "input_desktop"), "0", "{line}");
        desktops.push(desktop.to_string());
        drop(running);
        wait_gone(pid);
    }
    assert_ne!(
        desktops[0], desktops[1],
        "each launch tree gets its own desktop"
    );
    unsafe {
        CloseHandle(file);
        CloseHandle(pipe_read);
        CloseHandle(pipe_write);
    }
    no_own_desktop_left();
}

/// (2): closing the job kills a grandchild the restricted child started.
#[test]
fn closing_the_restricted_job_kills_the_grandchild() {
    let _serial = serial();
    let dir = workdir("tree");
    let mut running = launch(
        restricted_job(),
        &plan(true),
        &child_request("grandchild", dir.path().to_path_buf(), &[]),
    );
    let root = owned_process_id(&running.child);
    let line = running.line("WRT01 grandchild=");
    let grandchild: u32 = field(&line, "grandchild").parse().expect("grandchild pid");
    let members = running.job().member_pids().unwrap();
    assert!(
        members.contains(&root) && members.contains(&grandchild),
        "{members:?}"
    );
    let watch = open_process_wait_handle(grandchild).expect("grandchild wait handle");
    assert!(
        !watch.signaled(Duration::ZERO),
        "grandchild is alive before close"
    );
    drop(running.job.take());
    assert!(
        watch.signaled(Duration::from_secs(5)),
        "grandchild {grandchild} survived closing the job for 5 seconds"
    );
    wait_gone(root);
    drop(running);
    no_own_desktop_left();
}

fn powershell_request(
    cwd: PathBuf,
    env: std::collections::BTreeMap<String, String>,
) -> ProcessSpawnRequest {
    let root = system_root();
    request(
        format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"),
        [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Out.WriteLine('WRT01 cwd=' + (Get-Location).Path)",
        ]
        .map(str::to_string)
        .to_vec(),
        cwd,
        env,
    )
}

/// (3): no flag reaches DETACHED_PROCESS: PowerShell gets a console and starts in the requested
/// folder (the space's work folder), not C:\.
#[test]
fn restricted_powershell_starts_in_the_requested_folder() {
    let _serial = serial();
    let plan = plan(true);
    let space = space(&plan, "cwd");
    let work = space.path().join("work");
    let running = launch(
        restricted_job(),
        &plan,
        &powershell_request(work.clone(), space_environment(space.path())),
    );
    let line = running.line("WRT01 cwd=");
    let reported = line.strip_prefix("WRT01 cwd=").unwrap_or_default();
    assert_eq!(
        Path::new(reported),
        work.as_path(),
        "PowerShell must start in the requested folder: {line}"
    );
    drop(running);
    no_own_desktop_left();
}

/// (4): a planned-vs-actual mismatch refuses `token_verify_failed` naming the field, and leaves
/// no process, no desktop.
#[test]
fn token_mismatch_refuses_naming_the_field_and_leaves_nothing() {
    let _serial = serial();
    let dir = workdir("mismatch");
    for field_name in TokenField::ALL {
        let job = restricted_job();
        let plan = plan(true);
        let request = child_request("report", dir.path().to_path_buf(), &[]);
        let error = with_restricted_token_fault(field_name, || {
            spawn_restricted_suspended(&job, &request, &plan, &TestWindowLedger, None)
        })
        .expect_err("a mismatching child must be refused");
        assert_eq!(reason(&error), "token_verify_failed", "{error:?}");
        assert_eq!(
            error.details.get("field"),
            Some(&JsonValue::String(field_name.as_str().to_string()))
        );
        assert_eq!(
            error.details.get("child_terminated"),
            Some(&JsonValue::String("true".to_string())),
            "the created child was terminated: {error:?}"
        );
        assert!(
            matches!(error.details.get("message_zh_tw"), Some(JsonValue::String(text)) if !text.is_ascii())
        );
        assert_eq!(
            error.details.get("job_emptied"),
            Some(&JsonValue::String("true".to_string())),
            "the tree's job (child + console host) was emptied: {error:?}"
        );
        assert!(job.member_pids().unwrap().is_empty());
        assert_eq!(
            verify_job(&job).unwrap(),
            JobVerification::ActiveProcesses(0)
        );
        no_own_desktop_left();
    }
}

/// (5a): a base token that is itself restricted (a launch from inside a space) is refused
/// `caller_in_space` before any process exists.
#[test]
fn launch_from_inside_a_space_is_refused_before_any_process() {
    let _serial = serial();
    let dir = workdir("nested");
    let running = launch(
        restricted_job(),
        &plan(false),
        &child_request("nested", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 nested=");
    assert_eq!(field(&line, "nested"), "caller_in_space", "{line}");
    assert_eq!(field(&line, "members"), "0", "{line}");
    assert_eq!(field(&line, "children"), "0", "{line}");
    drop(running);
    no_own_desktop_left();
}

/// (5b): an elevated host is refused `elevated_session` before any object exists; a
/// non-elevated host is not. Run once at medium (build default) and once elevated
/// (BUILD_WIN_CONSOLE_SESSION=1); see the report's INTERACTIVE-RUN.
#[test]
fn elevated_host_is_refused_before_any_object() {
    let _serial = serial();
    let dir = workdir("elevated");
    let job = restricted_job();
    let outcome = spawn_restricted_suspended(
        &job,
        &child_request("sleep", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    );
    let elevated = host_elevated();
    // Printed for the verifier (run with --nocapture): which branch this host took.
    println!(
        "WRT01-ELEVATED-BRANCH host_elevated={} expect={}",
        u8::from(elevated),
        if elevated {
            "elevated_session"
        } else {
            "not_refused"
        }
    );
    if elevated {
        let error = outcome.expect_err("an elevated host must be refused");
        assert_eq!(reason(&error), "elevated_session", "{error:?}");
        assert!(job.member_pids().unwrap().is_empty());
    } else {
        let suspended = outcome.expect("a non-elevated host is not refused");
        drop(suspended);
    }
    assert!(matches!(
        terminate_job(&job, Instant::now() + Duration::from_secs(60)),
        Ok(JobVerification::ActiveProcesses(0))
    ));
    no_own_desktop_left();
}

/// A job that is not a fresh restricted job is refused before any process exists.
#[test]
fn plain_or_used_job_is_refused_before_any_process() {
    let _serial = serial();
    let dir = workdir("job");
    let plain = create_job_with_limits(&JobLimits::retained_defaults()).expect("plain job");
    let error = spawn_restricted_suspended(
        &plain,
        &child_request("sleep", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    )
    .expect_err("a plain job is refused");
    assert_eq!(reason(&error), "restricted_job_required", "{error:?}");
    assert!(plain.member_pids().unwrap().is_empty());
    let mut running = launch(
        restricted_job(),
        &plan(true),
        &child_request("sleep", dir.path().to_path_buf(), &[]),
    );
    let error = spawn_restricted_suspended(
        running.job(),
        &child_request("sleep", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    )
    .expect_err("a second tree in one job is refused");
    assert_eq!(reason(&error), "restricted_job_required", "{error:?}");
    assert_eq!(
        error.details.get("field"),
        Some(&JsonValue::String("fresh".to_string()))
    );
    assert_eq!(running.job().member_pids().unwrap().len(), 1);
    drop(running.job.take());
    drop(running);
    no_own_desktop_left();
}

/// The child never reaches the owner's interactive station or its desktops;
/// the test host itself can (control).
#[test]
fn restricted_child_cannot_open_the_interactive_station_or_desktop() {
    let _serial = serial();
    let host = interactive_access(false);
    assert_eq!(
        field(&format!("x {host}"), "winsta0"),
        "1",
        "control: the test host opens WinSta0 ({host})"
    );
    let dir = workdir("winsta0");
    let running = launch(
        restricted_job(),
        &plan(true),
        &child_request("report", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 restricted=");
    assert_eq!(field(&line, "winsta0"), "0", "{line}");
    assert_eq!(field(&line, "default_desktop"), "0", "{line}");
    assert_eq!(field(&line, "input_desktop"), "0", "{line}");
    assert!(
        !field(&line, "station").eq_ignore_ascii_case("WinSta0"),
        "{line}"
    );
    drop(running);
    no_own_desktop_left();
}

/// Agent trees share the logon-session station, yet tree 1 cannot read what
/// tree 2 put on the clipboard or in the global atom table: tree 2's clipboard write is blocked
/// (WRITECLIPBOARD), its atom lands in its own job's table (it reads it back), and tree 1 reads
/// neither the clipboard text (READCLIPBOARD) nor the atom (GLOBALATOMS).
#[test]
fn clipboard_and_global_atoms_do_not_cross_restricted_trees() {
    let _serial = serial();
    let dir = workdir("clip");
    let marker = format!(
        "wefton-wrt01-tree2-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(1)
    );
    let tree2 = launch(
        restricted_job(),
        &plan(true),
        &child_request(
            "clip",
            dir.path().to_path_buf(),
            &[
                ("WRT01_WRITE", marker.as_str()),
                ("WRT01_READ", marker.as_str()),
                ("WRT01_HOLD", "1"),
            ],
        ),
    );
    let tree2_line = tree2.line("WRT01 clip");
    assert_eq!(field(&tree2_line, "write_clip"), "0", "{tree2_line}");
    assert_eq!(field(&tree2_line, "write_atom"), "1", "{tree2_line}");
    assert_eq!(
        field(&tree2_line, "read"),
        "01",
        "tree 2 sees its own atom: {tree2_line}"
    );
    let tree1 = launch(
        restricted_job(),
        &plan(true),
        &child_request(
            "clip",
            dir.path().to_path_buf(),
            &[("WRT01_READ", marker.as_str())],
        ),
    );
    let tree1_line = tree1.line("WRT01 clip");
    assert_eq!(
        field(&tree1_line, "station"),
        field(&tree2_line, "station"),
        "both trees share the station: {tree1_line}"
    );
    assert_eq!(
        field(&tree1_line, "read"),
        "00",
        "tree 1 must see neither tree 2's clipboard text nor its atom: {tree1_line}"
    );
    drop((tree1, tree2));
    no_own_desktop_left();
}
