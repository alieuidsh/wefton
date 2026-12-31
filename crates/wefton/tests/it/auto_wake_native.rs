use super::*;

struct NativeWakeFixture {
    root: std::path::PathBuf,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    service: wefton_agents::runner_svc::RunnerService,
    request: wefton_agents::runner_svc::RunnerRequest,
    _set: wefton_cli::compose::ServiceSet,
    temp: tempfile::TempDir,
}

struct ActivityClock {
    inner: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    offset_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl wefton_execution_ports::clock::ClockPort for ActivityClock {
    fn now(&self) -> std::time::SystemTime {
        self.inner.now()
    }
    fn sleep(&self, ms: u64) {
        self.inner.sleep(ms);
    }
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.inner.boot_identity()
    }
    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.paired_sample()
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.reconcile_clock(clock)
    }
    fn deadline_after(&self, remaining: Duration) -> Option<std::time::Instant> {
        self.inner.deadline_after(remaining)
    }
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.boot_clock_evidence(operation_id)
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        let elapsed = self.inner.elapsed_origin();
        let offset_ms = self.offset_ms.clone();
        Box::new(move || {
            elapsed().saturating_add(Duration::from_millis(
                offset_ms.load(std::sync::atomic::Ordering::SeqCst),
            ))
        })
    }
}

impl NativeWakeFixture {
    fn new(script: &str, message_id: &str) -> Self {
        Self::new_with_offset(script, message_id, None)
    }

    fn new_with_offset(
        script: &str,
        message_id: &str,
        offset: Option<Arc<std::sync::atomic::AtomicU64>>,
    ) -> Self {
        use wefton_foundation::core_error::JsonNumber;
        use wefton_state_ports::store::InsertRecord;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: root.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
            .unwrap_or_else(|error| panic!("compose: {:?}", error.cause));
        let inputs = set.state_inputs().unwrap();
        let execution = set.execution_inputs().unwrap();
        let project = PROJECT;
        inputs
            .state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: [("name".into(), JsonValue::String("project".into()))].into(),
                },
            )
            .unwrap();
        let scoped = wefton::close_sequence::project_state(inputs.state.clone(), project.into());
        let store = scoped.store();
        let agent = "agent_10000000000000000000000000000001";
        insert_agent(store, &root, agent, "worker", &[]);
        insert_message(
            store,
            message_id,
            "human:test",
            agent,
            "TASK_ASSIGN",
            body_text("do the thing"),
            1,
            None,
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        store
            .insert(
                "runner-maintenance",
                &InsertRecord {
                    id: project.into(),
                    fields: [(
                        "last_ok".into(),
                        JsonValue::Number(JsonNumber::Unsigned(now_ms)),
                    )]
                    .into(),
                },
            )
            .unwrap();
        let child = root.join("session-child");
        wefton_testkit::exec_fixture::write_executable(&child, script.as_bytes(), 0o700).unwrap();
        let maintenance_context = context.clone();
        let maintenance = Arc::new(move |project: &str| {
            let args = vec![
                "maintenance".into(),
                "--project".into(),
                project.into(),
                "--actor".into(),
                "system:runner".into(),
            ];
            wefton::maintenance_command::run_with_steps(
                &args,
                &maintenance_context,
                vec![Box::new(
                    wefton_maintenance::ops_maintenance_steps::PruneStep,
                )],
                &mut Vec::new(),
            )
            .map(|_| ())
        });
        let wake = wefton_agents::runner_svc::wake::WakeConfig {
            exe: child,
            cwd: root.clone(),
            data_dir: root.clone(),
            environment: [("P08_SYNC".into(), root.to_string_lossy().into_owned())].into(),
            actor: "human:test".into(),
            max_concurrent: 8,
            per_runtime: Default::default(),
            max_starts_per_round: 20,
            memory_floor_mb: Some(0),
            turn_timeout_ms: 60_000,
        };
        let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = match offset {
            Some(offset_ms) => Arc::new(ActivityClock {
                inner: execution.clock.clone(),
                offset_ms,
            }),
            None => execution.clock.clone(),
        };
        let service = wefton_agents::runner_svc::runner_service(
            scoped.clone(),
            execution.backend.clone(),
            set.handles(),
            clock,
            execution.probe.clone(),
            execution.runner_host.clone(),
            execution.process.clone(),
        )
        .with_maintenance(maintenance)
        .with_dispatch_liveness()
        .with_wake(wake);
        let request = wefton_agents::runner_svc::RunnerRequest {
            project_id: project.into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_secs(10)),
            grace: None,
            paused: false,
            restart: None,
        };
        Self {
            root,
            state: scoped,
            service,
            request,
            _set: set,
            temp,
        }
    }

    fn close(self) {
        let state_ref = Arc::downgrade(&self.state);
        let Self {
            state,
            service,
            _set,
            temp,
            ..
        } = self;
        drop((state, service, _set));
        assert!(
            state_ref.upgrade().is_none(),
            "a wake worker still owns the fixture store"
        );
        temp.close().expect("remove the native wake fixture");
    }
}

struct ReleaseNativeChild(std::path::PathBuf);
impl Drop for ReleaseNativeChild {
    fn drop(&mut self) {
        let _ = std::fs::write(self.0.join("release"), b"go");
    }
}

#[test]
fn activity_from_both_streams_is_throttled() {
    use std::time::Instant;
    let offset = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let fixture = NativeWakeFixture::new_with_offset(
        r##"#!/bin/sh
sync="$P08_SYNC"
wait_for() {
    while [ ! -f "$sync/$1" ]; do
        [ -f "$sync/release" ] && exit 0
        /bin/sleep 0.02
    done
}
: > "$sync/ready"
wait_for stdout-start
printf a
/bin/sleep 0.1
printf b
: > "$sync/stdout-sent"
wait_for stderr-start
printf a >&2
/bin/sleep 0.1
printf b >&2
: > "$sync/stderr-sent"
wait_for release
"##,
        "msg_00000000000000000000000000000091",
        Some(offset.clone()),
    );
    let root = &fixture.root;
    let store = fixture.state.store();
    let service = &fixture.service;
    let request = &fixture.request;
    std::thread::scope(|scope| {
        let run = scope.spawn(|| {
            wefton_agents::runner_svc::run_runner_once(service, request).expect("round runs")
        });
        let _release = ReleaseNativeChild(root.clone());
        let deadline = Instant::now() + Duration::from_secs(60);
        let initial = loop {
            let rows = store.list("runner-running", &|_| true).unwrap();
            if let Some(row) = rows.first()
                && root.join("ready").exists()
            {
                break row.clone();
            }
            assert!(Instant::now() < deadline, "running row missing");
            std::thread::sleep(Duration::from_millis(10));
        };
        offset.fetch_add(5300, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(root.join("stdout-start"), b"go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut sent_at = None;
        let after_stdout = loop {
            let row = store.get("runner-running", &initial.id).unwrap().unwrap();
            if root.join("stdout-sent").exists() {
                let sent = sent_at.get_or_insert_with(Instant::now);
                if row.version > initial.version && sent.elapsed() >= Duration::from_millis(200) {
                    break row;
                }
            }
            if Instant::now() >= deadline {
                panic!("stdout update missing");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            after_stdout.version,
            initial.version + 1,
            "stdout should update once"
        );
        offset.fetch_add(5300, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(root.join("stderr-start"), b"go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut sent_at = None;
        let after_stderr = loop {
            let row = store.get("runner-running", &initial.id).unwrap().unwrap();
            if root.join("stderr-sent").exists() {
                let sent = sent_at.get_or_insert_with(Instant::now);
                if row.version > after_stdout.version
                    && sent.elapsed() >= Duration::from_millis(200)
                {
                    break row;
                }
            }
            if Instant::now() >= deadline {
                panic!("stderr update missing");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            after_stderr.version,
            initial.version + 2,
            "stderr should update once"
        );
        std::fs::write(root.join("release"), b"go").unwrap();
        run.join().unwrap();
    });
    fixture.close();
}

#[test]
fn uncertain_spawn_waits_then_retries_only_after_absent() {
    use std::sync::atomic::Ordering;
    let install = install();
    let store = install.project_store();
    let agent = "agent_99000000000000000000000000000001";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_99000000000000000000000000000001",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("work"),
        1,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    live().uncertain_mode.store(1, Ordering::SeqCst);
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    let rows = store.list("runner-wake-uncertain", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("token"),
        Some(&JsonValue::String("owner-token".into()))
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    assert_eq!(
        live().uncertain_attempts.load(Ordering::SeqCst),
        1,
        "uncertain spawn retried"
    );
    live().uncertain_mode.store(2, Ordering::SeqCst);
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    assert_eq!(
        live().uncertain_attempts.load(Ordering::SeqCst),
        2,
        "confirmed absent must permit exactly one new spawn"
    );
}

#[test]
fn uncertain_spawn_adopts_live_child_without_retry() {
    use std::sync::atomic::Ordering;
    let install = install();
    let store = install.project_store();
    let agent = "agent_99000000000000000000000000000002";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_99000000000000000000000000000002",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("work"),
        1,
        None,
    );
    let service = runner_service(&install, wake_config(&install, 8, 20), None);
    live().uncertain_mode.store(1, Ordering::SeqCst);
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    live().uncertain_mode.store(3, Ordering::SeqCst);
    let state = state_of(&install);
    std::thread::scope(|scope| {
        let observed = scope.spawn(move || running_row_seen(state, Duration::from_secs(30)));
        wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
        assert!(
            observed.join().unwrap(),
            "adopted child must have a running row"
        );
    });
    assert_eq!(
        live().uncertain_attempts.load(Ordering::SeqCst),
        1,
        "adoption retried the spawn"
    );
    assert!(
        store
            .list("runner-wake-uncertain", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        waiting_reason(store, agent).map(|row| row.0).as_deref(),
        Some("agent_busy"),
        "adopted child must be shown as busy"
    );
}

#[test]
fn uncertain_spawn_timeout_notifies_once_and_never_retries() {
    use std::sync::atomic::Ordering;
    let install = install();
    let store = install.project_store();
    let agent = "agent_99000000000000000000000000000003";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_99000000000000000000000000000003",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("work"),
        1,
        None,
    );
    let mut wake = wake_config(&install, 8, 20);
    wake.turn_timeout_ms = 1;
    let service = runner_service(&install, wake, None);
    live().uncertain_mode.store(1, Ordering::SeqCst);
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    std::thread::sleep(Duration::from_millis(10));
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    wefton_agents::runner_svc::run_runner_once(&service, &runner_request()).unwrap();
    assert_eq!(
        live().uncertain_attempts.load(Ordering::SeqCst),
        1,
        "timed-out uncertainty retried"
    );
    let messages = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&JsonValue::String("wake_uncertain".into())))).unwrap();
    assert_eq!(
        messages.len(),
        1,
        "uncertain ownership must raise one notice"
    );
    let Some(JsonValue::Object(body)) = messages[0].fields.get("body") else {
        panic!("notice body")
    };
    let Some(JsonValue::String(text)) = body.get("text") else {
        panic!("notice text")
    };
    assert!(
        text.contains("uncertain") && text.contains("未確認"),
        "notice must be bilingual: {text}"
    );
}

#[test]
fn exited_root_releases_running_row_while_output_remains_open() {
    use std::time::Instant;
    let fixture = NativeWakeFixture::new(
        r##"#!/bin/sh
sync="$P08_SYNC"
wait_for() {
    while [ ! -f "$sync/$1" ]; do
        [ -f "$sync/release" ] && exit 0
        /bin/sleep 0.02
    done
}
(wait_for release) &
printf '%s' "$!" > "$sync/descendant-pid"
: > "$sync/ready"
wait_for root-exit
exit 0
"##,
        "msg_99000000000000000000000000000004",
    );
    let root = &fixture.root;
    let store = fixture.state.store();
    let service = &fixture.service;
    let request = &fixture.request;
    std::thread::scope(|scope| {
        let run =
            scope.spawn(|| wefton_agents::runner_svc::run_runner_once(service, request).unwrap());
        let _release = ReleaseNativeChild(root.clone());
        let limit = Instant::now() + Duration::from_secs(60);
        let rows = loop {
            let rows = store.list("runner-running", &|_| true).unwrap();
            if !rows.is_empty() && root.join("ready").exists() {
                break rows;
            }
            if Instant::now() >= limit {
                panic!("runner child was not ready");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(rows.len(), 1, "confirmed spawn must have one running row");
        std::fs::write(root.join("root-exit"), b"go").unwrap();
        let limit = Instant::now() + Duration::from_secs(60);
        while Instant::now() < limit && !store.list("runner-running", &|_| true).unwrap().is_empty()
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let descendant = std::fs::read_to_string(root.join("descendant-pid")).unwrap();
        let output = std::fs::read_link(format!("/proc/{}/fd/1", descendant.trim()));
        if !output.is_ok_and(|path| path.to_string_lossy().starts_with("pipe:[")) {
            panic!("descendant output pipe did not remain open");
        }
        assert!(
            store.list("runner-running", &|_| true).unwrap().is_empty(),
            "exited root must release agent before output closes"
        );
        std::fs::write(root.join("release"), b"go").unwrap();
        run.join().unwrap();
    });
    fixture.close();
}

#[test]
fn real_iso_starts_wait_under_the_memory_floor_and_follow_when_it_is_met() {
    let install = install();
    let store = install.project_store();
    let agent = "agent_10000000000000000000000000000001";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000001",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    // No host has this much memory free.
    let mut wake = wake_config(&install, 8, 20);
    wake.memory_floor_mb = Some(u64::MAX);
    let service = runner_service(&install, wake, None);
    run_once(&service).expect("round runs");
    let (reason, error) = waiting_reason(store, agent).expect("the agent waits");
    assert_eq!(reason, "low_memory");
    assert!(error.unwrap().contains("runner.memory_floor_mb"));
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000001"),
        "QUEUED"
    );

    // The floor is met: the next round starts it with nobody's help.
    let mut wake = wake_config(&install, 8, 20);
    wake.memory_floor_mb = Some(1);
    let service = runner_service(&install, wake, None);
    run_once(&service).expect("round runs");
    assert_ne!(
        waiting_reason(store, agent).map(|row| row.0).as_deref(),
        Some("low_memory")
    );
    assert_ne!(
        message_delivery(store, "msg_00000000000000000000000000000001"),
        "QUEUED"
    );
}

#[test]
fn real_iso_starts_wait_when_the_disk_is_full_and_follow_when_space_returns() {
    const NAME: &str = "app_entry_tests::auto_wake::native::real_iso_starts_wait_when_the_disk_is_full_and_follow_when_space_returns";
    if std::env::var_os("FOURSMALL_TMPFS").is_none() {
        let disk = tempfile::tempdir().unwrap();
        let mount = disk.path().join("disk");
        std::fs::create_dir(&mount).unwrap();
        let exe = std::env::current_exe().unwrap();
        let output = std::process::Command::new("/usr/bin/bwrap")
            .args(["--dev-bind", "/", "/", "--size", "33554432", "--tmpfs"])
            .arg(&mount)
            .args(["--", exe.to_str().unwrap(), "--exact", NAME, "--nocapture"])
            .env("FOURSMALL_TMPFS", &mount)
            .output()
            .expect("bwrap tmpfs");
        assert!(
            output.status.success(),
            "tmpfs disk wait test failed: {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let mount = std::path::PathBuf::from(std::env::var_os("FOURSMALL_TMPFS").unwrap());
    let fill = mount.join("fill");
    for n in 0..80 {
        let chunk = mount.join(format!("fill{n}"));
        if std::fs::write(&chunk, vec![0u8; 512 * 1024]).is_err() {
            break;
        }
    }
    let _ = fill;

    let install = install();
    let store = install.project_store();
    let agent = "agent_10000000000000000000000000000001";
    insert_agent(store, &install.repo, agent, "worker", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000001",
        "human:test",
        agent,
        "TASK_ASSIGN",
        body_text("do the thing"),
        1,
        None,
    );
    let mut wake = wake_config(&install, 8, 20);
    wake.data_dir = mount.clone();
    let service = runner_service(&install, wake, None);
    run_once(&service).expect("round runs");
    let (reason, error) = waiting_reason(store, agent).expect("the agent waits");
    assert_eq!(reason, "low_disk");
    assert!(
        error.unwrap().contains("disk_space_low"),
        "wait names the full disk"
    );
    assert_eq!(
        message_delivery(store, "msg_00000000000000000000000000000001"),
        "QUEUED"
    );
    let notices = store
        .list("runner-escalation", &|row| row.id.contains("disk-short"))
        .unwrap();
    assert_eq!(notices.len(), 1, "the leader hears the full disk once");
    run_once(&service).expect("second round still waits");
    let notices = store
        .list("runner-escalation", &|row| row.id.contains("disk-short"))
        .unwrap();
    assert_eq!(notices.len(), 1, "the leader is not told again");

    for n in 0..80 {
        let _ = std::fs::remove_file(mount.join(format!("fill{n}")));
    }
    let mut wake = wake_config(&install, 8, 20);
    wake.data_dir = mount.clone();
    let service = runner_service(&install, wake, None);
    run_once(&service).expect("round runs after space returns");
    assert_ne!(
        waiting_reason(store, agent).map(|row| row.0).as_deref(),
        Some("low_disk")
    );
    assert_ne!(
        message_delivery(store, "msg_00000000000000000000000000000001"),
        "QUEUED"
    );
    // The cure clears the escalation, so a shortage that
    // comes back is told again. The first agent is busy now, so a second
    // agent with its own queued message waits out the next shortage.
    let notices = store
        .list("runner-escalation", &|row| row.id.contains("disk-short"))
        .unwrap();
    assert_eq!(notices.len(), 0, "the cure clears the escalation");
    let agent2 = "agent_10000000000000000000000000000002";
    insert_agent(store, &install.repo, agent2, "worker", &[]);
    insert_message(
        store,
        "msg_00000000000000000000000000000002",
        "human:test",
        agent2,
        "TASK_ASSIGN",
        body_text("do the other thing"),
        2,
        None,
    );
    for n in 0..80 {
        let chunk = mount.join(format!("fill{n}"));
        if std::fs::write(&chunk, vec![0u8; 512 * 1024]).is_err() {
            break;
        }
    }
    let mut wake = wake_config(&install, 8, 20);
    wake.data_dir = mount.clone();
    let service = runner_service(&install, wake, None);
    run_once(&service).expect("round runs when the disk fills again");
    let (reason, _) = waiting_reason(store, agent2).expect("the second agent waits");
    assert_eq!(reason, "low_disk");
    let notices = store
        .list("runner-escalation", &|row| row.id.contains("disk-short"))
        .unwrap();
    assert_eq!(notices.len(), 1, "the shortage is told again");
    let (pending, _) = wefton_state_ports::leader_inbox::peek(store, PROJECT);
    assert_eq!(
        pending.iter().filter(|n| n.kind == "disk_short").count(),
        2,
        "the leader hears it a second time"
    );
}

#[test]
fn livesmall_setting_change_wakes_a_waiting_turn_before_the_next_round() {
    livesmall_wakes_refusal(false);
}

#[test]
fn livesmall_opening_a_home_folder_wakes_a_waiting_turn_before_the_next_round() {
    livesmall_wakes_refusal(true);
}

struct StopNativeDaemon<'a>(Option<&'a dyn wefton_state_ports::store::StorePort>);

impl StopNativeDaemon<'_> {
    fn stop(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(store) = self.0 {
            store.update("runner-control", PROJECT, None, &mut |row| {
                row.fields
                    .insert("wanted".into(), JsonValue::String("stopped".into()));
                Ok(None)
            })?;
            self.0 = None;
        }
        Ok(())
    }
}

impl Drop for StopNativeDaemon<'_> {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn livesmall_wakes_refusal(open_home: bool) {
    use std::time::Instant;
    use wefton_agents::runner_svc::{run_daemon, run_runner_once};
    let message = "msg_98765432100000000000000000000001";
    let fixture = NativeWakeFixture::new(
        r#"#!/bin/sh
printf 'attempt\n' >> "$P08_SYNC/attempts"
printf 'error: missing tool in the sandbox (reason=sandbox_setup_required)\n' >&2
exit 75
"#,
        message,
    );
    let store = fixture.state.store();
    store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "createdAt".into(),
                JsonValue::String("2025-01-01T00:00:00.000Z".into()),
            );
            Ok(None)
        })
        .unwrap();
    for _ in 0..2 {
        run_runner_once(&fixture.service, &fixture.request).unwrap();
    }
    let before = store.get("runner-wake-pauses", message).unwrap().unwrap();
    assert!(before.fields.contains_key("signature"), "{before:?}");
    let mut request = fixture.request.clone();
    request.once = false;
    request.interval = Some(Duration::from_secs(60));
    let opened = open_home.then(|| tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap());
    std::thread::scope(|scope| {
        let run = scope.spawn(|| run_daemon(&fixture.service, &request));
        let mut stop = StopNativeDaemon(Some(store));
        let observe = |ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(60);
            while Instant::now() < deadline {
                if ready() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            false
        };
        let first_round = observe(&|| {
            store.get("runner-control", PROJECT).unwrap().is_some_and(|row|
                matches!(row.fields.get("holder_rounds_done"),
                    Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) if *n > 0))
        });
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: fixture.root.clone(),
            data_source: "flag".into(),
            actor: Some("human:test".into()),
            project: Some(PROJECT.into()),
            json_output: false,
            platform: "linux".into(),
        };
        let mut output = Vec::new();
        let args = if let Some(opened) = &opened {
            vec![
                "home".into(),
                "open".into(),
                opened.path().to_string_lossy().into_owned(),
            ]
        } else {
            ["settings", "set", "runner.stay_resident", "true"]
                .map(str::to_owned)
                .to_vec()
        };
        let handler = wefton::commands::table()
            .into_iter()
            .find(|entry| entry.group == args[0])
            .unwrap()
            .linux
            .unwrap();
        let changed = handler(&args, &context, &mut output);
        let woke = first_round
            && changed
                .as_ref()
                .is_ok_and(|code| *code == wefton_cli::cli_output::ExitCode::Success)
            && observe(&|| {
                std::fs::read_to_string(fixture.root.join("attempts"))
                    .is_ok_and(|text| text.lines().count() == 3)
            });
        // Ask the in-process daemon to exit, without signalling any process.
        stop.stop().unwrap();
        run.join().unwrap().unwrap();
        assert!(first_round, "the initial daemon round did not finish");
        assert!(
            changed
                .as_ref()
                .is_ok_and(|code| *code == wefton_cli::cli_output::ExitCode::Success),
            "{changed:?}"
        );
        assert!(
            woke,
            "the change did not re-arm the turn before the next round"
        );
    });
    fixture.close();
    if let Some(opened) = opened {
        opened.close().expect("remove the opened home folder");
    }
}

#[test]
fn real_iso_manyseats_low_memory_holds_ninth_and_tenth_without_stopping_eight() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    let mut fixture = NativeWakeFixture::new(
        r#"#!/bin/sh
echo "$@" >> "$P08_SYNC/starts"
n=0
while [ ! -f "$P08_SYNC/release" ] && [ "$n" -lt 600 ]; do
    /bin/sleep 0.1
    n=$((n+1))
done
echo "$@" >> "$P08_SYNC/finished"
"#,
        "msg_00000000000000000000000000000001",
    );
    let store = fixture.state.store();
    let agent = |n| format!("agent_{n:032}");
    let message = |n| format!("msg_{n:032}");
    let enqueue = |n| {
        insert_agent(store, &fixture.root, &agent(n), "worker", &[]);
        insert_message(
            store,
            &message(n),
            "human:test",
            &agent(n),
            "TASK_ASSIGN",
            body_text("work"),
            n,
            None,
        );
    };
    for n in 2..=8 {
        enqueue(n);
    }
    let low = Arc::new(AtomicBool::new(false));
    let pressure = low.clone();
    let observed = Arc::new(AtomicBool::new(false));
    let seen = observed.clone();
    fixture.service = fixture.service.with_wake_limits(Arc::new(move |wake| {
        wake.max_concurrent = 20;
        wake.memory_floor_mb = Some(if pressure.load(Ordering::SeqCst) {
            seen.store(true, Ordering::SeqCst);
            u64::MAX
        } else {
            0
        });
        Ok(())
    }));
    fixture.request.once = false;
    fixture.request.interval = Some(Duration::from_millis(200));
    let lines = |name: &str| {
        std::fs::read_to_string(fixture.root.join(name))
            .unwrap_or_default()
            .lines()
            .count()
    };
    std::thread::scope(|scope| {
        let run = scope
            .spawn(|| wefton_agents::runner_svc::run_daemon(&fixture.service, &fixture.request));
        let mut stop = StopNativeDaemon(Some(store));
        let release = ReleaseNativeChild(fixture.root.clone());
        let deadline = Instant::now() + Duration::from_secs(40);
        let until = |ready: &dyn Fn() -> bool| {
            while !ready() {
                assert!(
                    Instant::now() < deadline && !run.is_finished(),
                    "starts={} waits={:?}",
                    lines("starts"),
                    store.list("runner-waiting", &|_| true)
                );
                std::thread::sleep(Duration::from_millis(30));
            }
        };
        until(&|| lines("starts") == 8);
        low.store(true, Ordering::SeqCst);
        until(&|| observed.load(Ordering::SeqCst));
        enqueue(9);
        enqueue(10);
        until(&|| {
            (9..=10).all(|n| waiting_reason(store, &agent(n)).is_some_and(|r| r.0 == "low_memory"))
        });
        for n in 9..=10 {
            assert_eq!(message_delivery(store, &message(n)), "QUEUED");
        }
        assert_eq!(lines("starts"), 8);
        assert_eq!(store.list("runner-running", &|_| true).unwrap().len(), 8);
        low.store(false, Ordering::SeqCst);
        until(&|| lines("starts") == 10);
        assert_eq!(lines("finished"), 0);
        drop(release);
        until(&|| lines("finished") == 10);
        stop.stop().unwrap();
        run.join().unwrap().unwrap();
    });
    fixture.close();
}
