use super::*;
use std::path::PathBuf;
use wefton_isolation_rules::space_budget::{
    HostCaps, cpu_machine_pool_cores, cpu_quota_basis_points,
};

fn seat_limits(data: &Path, cap: Option<u64>) -> ScopeLimits {
    let pool = cpu_quota_basis_points(cpu_machine_pool_cores(HostCaps::linux().logical_cpus));
    ScopeLimits::from_policy("256m", 1024, 1.0)
        .unwrap()
        .with_pool_share(cap, 25)
        .with_run_slice(data.to_path_buf(), pool, true)
}

#[test]
fn scope_seats_share_a_pool_and_keep_an_explicit_cpu_quota() {
    for cap in [None, Some(5000)] {
        let data = Path::new("/data/scope-test");
        let limits = seat_limits(data, cap);
        let args = limits.clone().args("wefton-bwrap-test");
        assert!(args.contains(&format!("--slice={}", pool_slice_name(data))));
        assert!(args.contains(&"--property=CPUWeight=25".to_string()));
        assert_eq!(
            args.iter()
                .find(|arg| arg.starts_with("--property=CPUQuota="))
                .map(String::as_str),
            cap.map(|_| "--property=CPUQuota=50.00%")
        );
        assert!(args.iter().any(|arg| arg == "--property=TasksMax=1024"));
        let mut calls = 0;
        let result = Scope::with_detection(limits.clone(), "/run/user/1000".into(), |_, args| {
            calls += 1;
            if calls == 1 {
                Ok(Probe::Unavailable)
            } else {
                assert!(
                    !args
                        .iter()
                        .any(|arg| arg.starts_with("--property=CPUWeight="))
                );
                assert_eq!(
                    args.contains(&"--property=CPUQuota=50.00%".to_string()),
                    cap.is_some()
                );
                assert!(args.contains(&"--property=TasksMax=1024".to_string()));
                Ok(Probe::Ready)
            }
        });
        assert!(result.unwrap().cpu_degraded());
        assert_eq!(calls, 2);
        let result = Scope::with_detection(limits, "/run/user/1000".into(), |_, _| {
            Ok(Probe::GuardsUnverified)
        });
        assert!(result.is_err());
    }
}

struct CpuOffSlice {
    parent: String,
    runtime_dir: String,
}

impl CpuOffSlice {
    fn set(&self, value: &str) -> bool {
        let mut command = Command::new(SYSTEMCTL);
        command.args(["--user", "set-property", "--runtime", &self.parent, value]);
        command.env("XDG_RUNTIME_DIR", &self.runtime_dir);
        scope_command(command, Duration::from_secs(3)).exit_code() == Some(0)
    }
}

impl Drop for CpuOffSlice {
    fn drop(&mut self) {
        self.set("DisableControllers=");
    }
}

#[test]
fn real_iso_scope_rvq_shared_seat_without_cpu_controller() {
    let name = format!("rvqoff{}", std::process::id());
    let controller = CpuOffSlice {
        parent: format!("{name}.slice"),
        runtime_dir: user_runtime_dir(),
    };
    if !controller.set("DisableControllers=cpu") {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
            Ok("1")
        );
        eprintln!("SKIPPED: no systemd user manager for CPU-controller reproduction");
        return;
    }
    let slice = format!("{name}-seats.slice");
    let data = Path::new("/data/scope-test");
    let detect = |limits| {
        Scope::detect_in_slice(
            limits,
            controller.runtime_dir.clone(),
            Some(&slice),
            Instant::now() + Duration::from_secs(3),
        )
    };
    let scope = detect(seat_limits(data, None)).expect("seat keeps its memory and task guards");
    assert!(scope.cpu_degraded());
    let mut payload = Command::new("/bin/sh");
    payload.args([
        "-c",
        r#"IFS= read -r group </proc/self/cgroup || exit 1
dir=/sys/fs/cgroup${group#0::}
IFS= read -r memory <"$dir/memory.max" || exit 2
IFS= read -r tasks <"$dir/pids.max" || exit 3
[ "$memory" = 268435456 ] && [ "$tasks" = 1024 ] && [ ! -e "$dir/cpu.weight" ]"#,
    ]);
    let output = scope_command(scope.wrap_command(payload), Duration::from_secs(3));
    assert_eq!(
        output.exit_code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let error = detect(seat_limits(data, Some(10000)))
        .err()
        .expect("explicit CPU cap refuses");
    assert!(error.to_string().contains("explicit CPU quota"), "{error}");
    let error = detect(seat_limits(data, None).require_pool_quota(true))
        .err()
        .expect("explicit cpu.total refuses");
    assert!(error.to_string().contains("explicit cpu.total"), "{error}");
}

const CHILD: &str = "WEFTON_TEST_BUSY_SEAT";
const CHILD_CPU: &str = "WEFTON_TEST_BUSY_SEAT_CPU";
const WORK: Duration = Duration::from_secs(2);

#[allow(unsafe_code)]
fn thread_cpu_time() -> Duration {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut value) },
        0
    );
    Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
}

fn await_marker(path: &Path, timeout: Duration) {
    let until = Instant::now() + timeout;
    while !path.is_file() {
        assert!(Instant::now() < until, "missing test barrier {path:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[allow(unsafe_code)]
fn burn_one_cpu(marker: &Path) {
    let cpu: usize = std::env::var(CHILD_CPU).unwrap().parse().unwrap();
    let mut affinity = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
    assert!(cpu < libc::CPU_SETSIZE as usize);
    unsafe { libc::CPU_SET(cpu, &mut affinity) };
    assert_eq!(
        unsafe {
            libc::pthread_setaffinity_np(libc::pthread_self(), size_of_val(&affinity), &affinity)
        },
        0
    );
    std::fs::File::create_new(marker).unwrap();
    await_marker(&marker.with_file_name("go"), Duration::from_secs(7));
    let before = thread_cpu_time();
    let end = Instant::now() + WORK;
    while Instant::now() < end {
        std::hint::spin_loop();
    }
    println!("busy_cpu_ms={}", (thread_cpu_time() - before).as_millis());
}

fn scope_command(command: Command, timeout: Duration) -> wefton_process::bounded::BoundedOutcome {
    run_bounded(BoundedSpec {
        program: command.get_program().to_string_lossy().into_owned(),
        args: command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
        env: command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(1),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    })
}

fn run_busy(command: Command) -> u64 {
    let result = scope_command(command, Duration::from_secs(12));
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert_eq!(
        result.exit_code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    stdout
        .split_whitespace()
        .find_map(|word| word.strip_prefix("busy_cpu_ms="))
        .expect("child reported CPU time")
        .parse()
        .unwrap()
}

#[test]
#[allow(unsafe_code)]
fn real_iso_seat_cpu_contention_keeps_host_responsive() {
    if let Some(marker) = std::env::var_os(CHILD) {
        burn_one_cpu(&PathBuf::from(marker));
        return;
    }
    let scratch = crate::test_scratch::Scratch::new("seat-cpu").unwrap();
    let limits = seat_limits(scratch.as_ref(), None);
    let detect = || Scope::detect(limits.clone(), Duration::from_secs(2));
    let first = match detect() {
        Ok(scope) => scope,
        Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
            eprintln!("SKIPPED: shared user scope unavailable: {error}");
            return;
        }
        Err(error) => panic!("shared user scope unavailable: {error}"),
    };
    assert!(!first.cpu_degraded(), "this test needs CPU sharing");
    let cpu = unsafe { libc::sched_getcpu() };
    assert!(cpu >= 0);
    let test = format!(
        "{}::real_iso_seat_cpu_contention_keeps_host_responsive",
        module_path!().split_once("::").unwrap().1,
    );
    let executable = std::env::current_exe().unwrap();
    let child = |index: usize| {
        let mut command = Command::new(&executable);
        command.args(["--exact", &test, "--nocapture"]);
        command.env(CHILD, scratch.as_ref().join(index.to_string()));
        command.env(CHILD_CPU, cpu.to_string());
        command
    };
    let seats: Vec<_> = std::iter::once(first)
        .chain((1..12).map(|_| detect().unwrap()))
        .enumerate()
        .map(|(index, scope)| scope.wrap_command(child(index)))
        .collect();
    let outside = child(seats.len());
    let mut host = Command::new(PROGRAM);
    host.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--slice=app.slice",
        "--",
    ])
    .arg(outside.get_program())
    .args(outside.get_args())
    .envs(
        outside
            .get_envs()
            .filter_map(|(key, value)| Some((key, value?))),
    )
    .env("XDG_RUNTIME_DIR", user_runtime_dir());
    std::thread::scope(|group| {
        let seats: Vec<_> = seats
            .into_iter()
            .map(|cmd| group.spawn(move || run_busy(cmd)))
            .collect();
        let host = group.spawn(move || run_busy(host));
        for index in 0..=seats.len() {
            await_marker(
                &scratch.as_ref().join(index.to_string()),
                Duration::from_secs(3),
            );
        }
        std::fs::File::create_new(scratch.as_ref().join("go")).unwrap();
        let host_ms = host.join().unwrap();
        let seats_ms: Vec<_> = seats.into_iter().map(|seat| seat.join().unwrap()).collect();
        println!("CPU on one contested logical CPU: host {host_ms} ms, seats {seats_ms:?}");
        assert!(
            seats_ms.iter().all(|&seat| seat > 0),
            "all twelve seats ran"
        );
        assert!(host_ms >= 400 && seats_ms.iter().all(|&seat| host_ms > 3 * seat));
    });
}

#[test]
fn pool_slice_name_shape_is_strict() {
    assert!(is_pool_slice_name("wefton-pool-0123456789abcdef.slice"));
    assert!(is_pool_slice_name(&pool_slice_name(Path::new("/data/one"))));
    for bad in [
        "wefton-pool-0123456789abcde.slice",
        "wefton-pool-0123456789abcdef0.slice",
        "wefton-pool-0123456789ABCDEF.slice",
        "wefton-pool-0123456789abcdeg.slice",
        "wefton-pool.slice",
        "wefton.slice",
        "wefton-pool-0123456789abcdef.scope",
        "wefton-pool-.slice",
        "other-0123456789abcdef.slice",
        "",
    ] {
        assert!(!is_pool_slice_name(bad), "{bad}");
    }
}

fn show_slice(slice: &str, property: &str) -> Option<String> {
    show_property(
        &user_runtime_dir(),
        slice,
        property,
        Instant::now() + Duration::from_secs(5),
    )
}

/// The whole Description of a slice: `show_slice` only reads the first
/// word, and the data folder stands after several.
fn slice_description(slice: &str) -> String {
    show_properties(
        &user_runtime_dir(),
        slice,
        &["Description"],
        Instant::now() + Duration::from_secs(5),
    )
    .into_iter()
    .find(|(name, _)| name == "Description")
    .map(|(_, value)| value)
    .unwrap_or_default()
}

fn slice_is_loaded(slice: &str) -> bool {
    show_slice(slice, "ActiveState").as_deref() == Some("active")
}

/// Gone for every purpose: not active, no drop-in left,
/// no drop-in files under the runtime dir. (A stopped and reverted
/// slice stays `loaded` in the manager: an inactive ghost without
/// cgroup or drop-in, hidden from the unit list.)
fn slice_is_gone(slice: &str) -> bool {
    if slice_is_loaded(slice) {
        return false;
    }
    if show_slice(slice, "DropInPaths").is_some_and(|paths| !paths.trim().is_empty()) {
        return false;
    }
    let conf_dir = Path::new(&user_runtime_dir())
        .join("systemd/user.control")
        .join(format!("{slice}.d"));
    match std::fs::read_dir(&conf_dir) {
        Ok(entries) => entries
            .flatten()
            .all(|entry| !entry.path().extension().is_some_and(|ext| ext == "conf")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn slice_has_quota_and_weight(slice: &str) -> bool {
    let quota = show_slice(slice, "CPUQuotaPerSecUSec");
    let weight = show_slice(slice, "CPUWeight");
    !matches!(quota.as_deref(), None | Some("infinity") | Some(""))
        && weight.as_deref() == Some(&SEAT_CPU_WEIGHT.to_string())
}

/// Two installations live side by side: the removal of one takes only
/// its own slice, and the shared ancestors stay.
#[test]
fn real_iso_pool_slice_remove_keeps_other_installations() {
    let gone = std::env::temp_dir().join(format!("slice-two-gone-{}", std::process::id()));
    std::fs::create_dir_all(&gone).unwrap();
    let kept_scratch = crate::test_scratch::Scratch::new("slice-two-b").unwrap();
    for dir in [gone.as_path(), kept_scratch.as_ref()] {
        match Scope::detect(seat_limits(dir, None), Duration::from_secs(2)) {
            Ok(_) => {}
            Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
                eprintln!("SKIPPED: shared user scope unavailable: {error}");
                let _ = std::fs::remove_dir_all(&gone);
                return;
            }
            Err(error) => panic!("shared user scope unavailable: {error}"),
        }
    }
    let gone_slice = pool_slice_name(&gone);
    let kept = pool_slice_name(kept_scratch.as_ref());
    assert_ne!(gone_slice, kept);
    assert!(slice_is_loaded(&gone_slice) && slice_is_loaded(&kept));
    assert!(slice_has_quota_and_weight(&gone_slice) && slice_has_quota_and_weight(&kept));
    // The removal: the folder goes first, then its slice, like uninstall.
    std::fs::remove_dir_all(&gone).unwrap();
    release_removed_pool_slice(&gone_slice);
    assert!(
        slice_is_gone(&gone_slice),
        "the removed installation's slice goes"
    );
    assert!(
        slice_is_loaded(&kept),
        "the other installation keeps its slice"
    );
    assert!(slice_has_quota_and_weight(&kept));
    assert!(slice_is_loaded("wefton.slice"), "the shared ancestor stays");
}

/// The race test's control: repeated quiet starts all verify, so a
/// failure there means the host itself is flaky, not the race.
#[test]
fn real_iso_pool_slice_quiet_starts_all_verify() {
    let scratch = crate::test_scratch::Scratch::new("slice-quiet").unwrap();
    let limits = seat_limits(scratch.as_ref(), None).require_pool_quota(true);
    for round in 0..50 {
        match Scope::detect(limits.clone(), Duration::from_secs(10)) {
            Ok(scope) if !scope.cpu_degraded() => {}
            Ok(_) => {
                eprintln!("SKIPPED: the host degrades quiet starts (round {round})");
                return;
            }
            Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
                eprintln!("SKIPPED: shared user scope unavailable: {error}");
                return;
            }
            Err(error) => panic!("shared user scope unavailable: {error}"),
        }
    }
}

/// Launches beside a sweep that runs all the time, 80 rounds: every
/// launch still lands with its quota and weight (the read-back proves
/// each one), and the sweep never touches the live slice. All launches
/// carry quota and weight; nothing is ended.
#[test]
fn real_iso_pool_slice_sweep_beside_launches_keeps_quota_and_weight() {
    // This test sweeps continuously, so it holds the sweep window like
    // the tests that plant leftovers: its sweeps must not steal theirs.
    let _window = hold_sweep_window();
    let scratch = crate::test_scratch::Scratch::new("slice-race").unwrap();
    let data: PathBuf = scratch.as_ref().to_path_buf();
    let limits = seat_limits(&data, None).require_pool_quota(true);
    match Scope::detect(limits.clone(), Duration::from_secs(2)) {
        Ok(scope) if !scope.cpu_degraded() => {}
        Ok(_) => {
            eprintln!("SKIPPED: this test needs CPU sharing with a verifiable pool");
            return;
        }
        Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
            eprintln!("SKIPPED: shared user scope unavailable: {error}");
            return;
        }
        Err(error) => panic!("shared user scope unavailable: {error}"),
    }
    let slice = pool_slice_name(&data);
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|group| {
        // The sweep runs all the time, like runner starts and doctor
        // cleans landing during turns. Paced, so the sweeps race the
        // launches instead of melting the manager.
        let hammer = group.spawn(|| {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                sweep_orphaned_pool_slices();
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        for round in 0..80u64 {
            let scope = Scope::detect(limits.clone(), Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("start {round} failed: {error}"));
            assert!(
                !scope.cpu_degraded(),
                "start {round} lost its quota or weight"
            );
            // A real launch in the scope:
            // only a launch proves the slice held.
            let mut inner = Command::new("/bin/sleep");
            inner.arg("0.2");
            let out = scope.wrap_command(inner).output().expect("spawn");
            assert!(out.status.success(), "launch {round} failed: {out:?}");
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        hammer.join().unwrap();
    });
    assert!(slice_is_loaded(&slice), "the slice stands after the race");
    assert!(
        slice_has_quota_and_weight(&slice),
        "the slice kept its quota and weight"
    );
}

/// The sweep tests' mutual exclusion: planted crash leftovers (data
/// folder gone by design) are global sweep bait, so the tests that plant
/// or sweep them hold this lock across their whole orphan window. Same
/// path and key in the installed runner test and the doctor test.
fn hold_sweep_window() -> wefton_host_state::run_locks::RunLock {
    let dir = wefton_testkit::shared_by_this_user("wefton-test-sweep-claim");
    wefton_host_state::run_locks::take_exclusive_waiting(
        &dir,
        "sweep-test",
        Duration::from_secs(120),
    )
    .expect("the sweep test lock")
}

/// What a crash left (empty, its data folder gone) goes with the sweep;
/// a live data folder keeps its slice, empty or not.
#[test]
fn real_iso_pool_slice_sweep_removes_crash_leftover() {
    let _sweep = hold_sweep_window();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let crashed = std::env::temp_dir().join(format!(
        "slice-crashed-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&crashed).unwrap();
    let live = crate::test_scratch::Scratch::new("slice-sweep-live").unwrap();
    for dir in [crashed.as_path(), live.as_ref()] {
        match Scope::detect(seat_limits(dir, None), Duration::from_secs(2)) {
            Ok(_) => {}
            Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
                eprintln!("SKIPPED: shared user scope unavailable: {error}");
                let _ = std::fs::remove_dir_all(&crashed);
                return;
            }
            Err(error) => panic!("shared user scope unavailable: {error}"),
        }
    }
    let leftover = pool_slice_name(&crashed);
    let kept = pool_slice_name(live.as_ref());
    assert!(slice_is_loaded(&leftover) && slice_is_loaded(&kept));
    // The slice carries its data folder in its Description: that is what
    // the sweep reads back to tell a leftover from a live slice.
    assert_eq!(
        slice_description(&leftover),
        format!(
            "{POOL_SLICE_DESCRIPTION_PREFIX}{}",
            std::fs::canonicalize(&crashed).unwrap().display()
        )
    );
    // The crash: the data folder goes without any release.
    std::fs::remove_dir_all(&crashed).unwrap();
    let sweep = sweep_orphaned_pool_slices();
    assert!(sweep.removed >= 1, "the sweep took the leftover: {sweep:?}");
    assert!(slice_is_gone(&leftover), "the crash leftover goes");
    assert!(
        slice_is_loaded(&kept),
        "the live data folder keeps its slice"
    );
}

/// A person's own stricter weight is kept (read first, never raise),
/// a looser one is weighed down to the seat. On the test's own units:
/// the shared outer slice is asserted by the host-protection test, and
/// writing a transient weight there would race every other test's start
/// on a shared host.
#[test]
fn real_iso_slice_weight_keeps_a_stricter_weight_and_lowers_a_looser_one() {
    fn set_property(unit: &str, value: &str) -> bool {
        let mut command = Command::new(SYSTEMCTL);
        command.args(["--user", "set-property", "--runtime", unit, value]);
        command.env("XDG_RUNTIME_DIR", user_runtime_dir());
        scope_command(command, Duration::from_secs(3)).exit_code() == Some(0)
    }
    let me = std::process::id();
    for (unit, start) in [
        (format!("rvqstrict{me}.slice"), "CPUWeight=10"),
        (format!("rvqloose{me}.slice"), "CPUWeight=100"),
    ] {
        if !set_property(&unit, start)
            && std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1")
        {
            eprintln!("SKIPPED: no systemd user manager for the weight test");
            return;
        }
        set_slice_weight(
            &user_runtime_dir(),
            &unit,
            Instant::now() + Duration::from_secs(5),
        );
        let weight = show_slice(&unit, "CPUWeight");
        // Only units this test made, only back to unset.
        let mut revert = Command::new(SYSTEMCTL);
        revert.args(["--user", "revert", &unit]);
        revert.env("XDG_RUNTIME_DIR", user_runtime_dir());
        scope_command(revert, Duration::from_secs(3));
        if start.ends_with("=10") {
            assert_eq!(weight.as_deref(), Some("10"), "a stricter weight stays");
        } else {
            assert_eq!(
                weight.as_deref(),
                Some(SEAT_CPU_WEIGHT.to_string().as_str()),
                "a looser weight is weighed down to the seat"
            );
        }
    }
}

#[test]
fn real_iso_seat_outer_slice_carries_host_protection_weight() {
    let scratch = crate::test_scratch::Scratch::new("seat-outer").unwrap();
    let scope = match Scope::detect(seat_limits(scratch.as_ref(), None), Duration::from_secs(2)) {
        Ok(scope) => scope,
        Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
            eprintln!("SKIPPED: shared user scope unavailable: {error}");
            return;
        }
        Err(error) => panic!("shared user scope unavailable: {error}"),
    };
    assert!(!scope.cpu_degraded(), "this test needs CPU sharing");
    let leaf = pool_slice_name(scratch.as_ref());
    let outer = ancestor_slice_names(&leaf)
        .into_iter()
        .next()
        .unwrap_or(leaf);
    assert_eq!(outer, "wefton.slice");
    // From the kernel, not the manager: the cgroup file at the level
    // where the seats meet the person's slices.
    let group = show_property(
        &user_runtime_dir(),
        &outer,
        "ControlGroup",
        Instant::now() + Duration::from_secs(3),
    )
    .expect("the user manager names the outer slice cgroup");
    let weight_path = Path::new("/sys/fs/cgroup")
        .join(group.trim_start_matches('/'))
        .join("cpu.weight");
    let weight =
        std::fs::read_to_string(&weight_path).expect("kernel cpu.weight at the outer slice");
    // At or below the seat: the launch weighs the outer slice down from
    // the kernel default, and a person's own stricter weight stays.
    let weight: u32 = weight.trim().parse().expect("numeric cpu.weight");
    assert!(
        (1..=SEAT_CPU_WEIGHT).contains(&weight),
        "outer slice weight from {}",
        weight_path.display()
    );
}
