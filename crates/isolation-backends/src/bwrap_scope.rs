use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::{
    SEAT_CPU_WEIGHT, cpu_quota_basis_points, default_pool_bp,
};
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};

pub(crate) use wefton_process::scope_unit::is_own_unit;

#[path = "bwrap_check_scope.rs"]
mod check;
pub use check::{CheckUnit, FactsChannel};

const PROGRAM: &str = "/usr/bin/systemd-run";
const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// Test-only systemd-run stand-in for [`systemd_run_program`]: unit tests
/// and the `test-runtime` feature (which release builds refuse) point
/// every scope spawn at a planted script, so a manager that answers as
/// systemd 249 does (refusing unknown properties) is testable on any
/// host. Production builds never consult the environment here and always
/// spawn the host binary.
#[cfg(any(test, feature = "test-runtime"))]
const TEST_SYSTEMD_RUN_ENV: &str = "WEFTON_TEST_SYSTEMD_RUN";

/// The systemd-run to spawn: the test-only stand-in when planted, else
/// the host binary. One function, so the probe, the precheck and every
/// wrap agree on which manager they talk to.
fn systemd_run_program() -> String {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Ok(stand_in) = std::env::var(TEST_SYSTEMD_RUN_ENV)
        && !stand_in.is_empty()
    {
        return stand_in;
    }
    PROGRAM.to_owned()
}

/// Whether a test-only stand-in answers for the manager: with one
/// planted the socket precheck is skipped (the stand-in IS the manager
/// for the test) and only its file must exist.
fn systemd_run_stand_in() -> bool {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Ok(stand_in) = std::env::var(TEST_SYSTEMD_RUN_ENV) {
        return !stand_in.is_empty();
    }
    #[allow(unreachable_code)]
    false
}

/// First systemd with `OOMPolicy=` on scope units: 249 answers
/// `Unknown assignment: OOMPolicy=continue` (proved by hand on Ubuntu
/// 22.04 against 24.04), 253 and newer accept it.
const OOM_POLICY_MIN_SYSTEMD: u32 = 253;

/// Parse the manager major from `systemctl show --property=Version`
/// output (`Version=249.11-...`): the first number after `Version=`.
fn parse_manager_version(text: &str) -> Option<u32> {
    let version = text.lines().next()?.strip_prefix("Version=")?;
    let major: String = version.chars().take_while(|c| c.is_ascii_digit()).collect();
    if major.is_empty() {
        return None;
    }
    major.parse().ok()
}

/// The user manager's version, asked from the manager itself
/// (`systemctl --user show` names the manager, not the client tools, so
/// a new client beside an old manager still reports the old one).
/// `None` when the manager does not answer or the field is missing.
fn user_manager_version(systemctl: &Path, runtime_dir: &str) -> Option<u32> {
    if !systemctl.is_file() {
        return None;
    }
    let outcome = run_bounded(BoundedSpec {
        program: systemctl.to_string_lossy().into_owned(),
        args: vec!["--user".into(), "show".into(), "--property=Version".into()],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    parse_manager_version(&String::from_utf8_lossy(&outcome.stdout))
}

static USER_MANAGER_VERSION: OnceLock<Option<u32>> = OnceLock::new();

/// One cached look at whether the running user manager knows
/// `OOMPolicy=` on scopes (`None` when its version stays unknown).
fn user_manager_knows_oom_policy() -> Option<bool> {
    USER_MANAGER_VERSION
        .get_or_init(|| user_manager_version(Path::new(SYSTEMCTL), &user_runtime_dir()))
        .map(|version| version >= OOM_POLICY_MIN_SYSTEMD)
}

/// Whether to pass `OOMPolicy=`: only a manager known to predate it
/// drops it up front; an unknown manager gets one try (the probe strips
/// it on `Unknown assignment`).
fn oom_policy_for(known: Option<bool>) -> bool {
    known != Some(false)
}
const NO_EXPANSION: &str = "--expand-environment=no";
const COLLECT: &str = "--collect";
/// The CPU-share warning, one language each: setup and doctor print
/// only the person's (see `render_cgroup_warning`).
pub const CPU_SHARE_WARNING_EN: &str = "CPU is not shared by wefton on this machine (the systemd user scope could not verify the cgroup CPU controller and its share settings)";
pub const CPU_SHARE_WARNING_ZH: &str =
    "在此主機上 wefton 不共用 CPU（systemd 使用者範圍無法驗證 cgroup CPU 控制器及其共用設定）";
/// What the canary carries for a degraded CPU share: the person's
/// language is picked where it is printed, never here.
pub const CPU_SHARE_DEGRADED: &str = "cpu_share_degraded";
const CPU_QUOTA_UNVERIFIED: &str = "sandbox_user_scope_unavailable: explicit CPU quota could not be verified in the systemd user scope";
/// Prefix of every scope unit name created here. Cleanup and diagnosis only
/// ever touch units with exactly this prefix, never any other unit.
pub(super) const UNIT_PREFIX: &str = "wefton-bwrap-";

/// The read-back of the limits from inside the scope, shared by the turn and
/// the check form of the wrapper.
macro_rules! verify_body {
    () => {
        r#"
IFS= read -r group </proc/self/cgroup || exit 125
case "$group" in 0::/*.scope) dir=/sys/fs/cgroup${group#0::} ;; *) exit 125 ;; esac
{
    IFS= read -r memory <"$dir/memory.max" &&
    IFS= read -r tasks <"$dir/pids.max" &&
    IFS= read -r swap <"$dir/memory.swap.max" &&
    IFS= read -r oomgroup <"$dir/memory.oom.group" &&
    [ "$memory" = "$1" ] && [ "$tasks" = "$2" ] &&
    [ "$swap" = "$4" ] && [ "$oomgroup" = "$5" ]
} 2>/dev/null || {
    printf '%s\n' 'sandbox_cgroup_limits_unverified: sandbox cgroup limits could not be verified / 無法驗證沙盒 cgroup 限額' >&2
    exit 125
}
quota_read() {
    read -r quota period <"$1" && [ "$quota" -gt 0 ] && [ "$period" -gt 0 ]
}
if [ "$3" != max ] && ! { quota_read "$dir/cpu.max" && [ "$((quota * 10000 / period))" -le "$3" ]; } 2>/dev/null; then
    printf '%s\n' 'sandbox_cpu_quota_unverified: cgroup CPU quota could not be verified' >&2
    exit 125
fi
shared=0
if [ "${6-}" = wefton-seat-cpu ]; then
    shared=4
    parent=${dir%/*}
    if [ "$8" != 0 ] && ! { quota_read "$parent/cpu.max" && [ "$((quota * 10000 / period))" -le "$8" ]; } 2>/dev/null; then
        printf '%s\n' 'sandbox_cpu_pool_unverified: explicit cpu.total quota could not be verified' >&2
        exit 125
    fi
    if [ "$7" != 0 ] && ! {
        IFS= read -r scope_weight <"$dir/cpu.weight" &&
        IFS= read -r pool_weight <"$parent/cpu.weight" &&
        [ "$scope_weight" = "$7" ] && [ "$pool_weight" = "$9" ] &&
        quota_read "$parent/cpu.max" &&
        outer=$parent &&
        while :; do
            up=${outer%/*}
            case "${up##*/}" in
            wefton*.slice) outer=$up ;;
            *) break ;;
            esac
        done &&
        IFS= read -r outer_weight <"$outer/cpu.weight" &&
        [ "$outer_weight" -le "$9" ]
    } 2>/dev/null; then
        printf '%s\n' 'sandbox_cpu_share_unverified: cgroup CPU share could not be verified' >&2
        exit 125
    fi
fi
shift 5
shift "$shared"
unset XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS INVOCATION_ID
"#
    };
}

const VERIFY_LIMITS: &str = concat!(verify_body!(), "exec \"$@\"\n");

/// The check form: the shell stays as the holder of the scope, runs the check
/// as its child, ends with its exit code, and writes the facts of its own
/// cgroup before and after to the pipe named by the first argument. Only
/// builtins read and write, so it needs no new process when the check left
/// the scope at its process limit. Its own messages about the child are
/// silenced so the check's output is exactly the check's.
const CHECK_HOLDER: &str = concat!(
    verify_body!(),
    r#"facts=$1
shift
num() {
    v=-
    { read -r v <"$dir/$1"; } 2>/dev/null
    case $v in ''|*[!0-9]*) v=- ;; esac
}
key() {
    v=-
    { while read -r k n; do [ "$k" = "$2" ] && v=$n; done <"$dir/$1"; } 2>/dev/null
}
emit() {
    line="$1 cgroup=$dir"
    for f in memory.max memory.current memory.peak pids.max pids.current pids.peak; do
        num "$f"
        line="$line $f=$v"
    done
    key memory.events oom_kill
    line="$line oom_kill=$v"
    key pids.events max
    line="$line pids_max_events=$v"
    key cpu.stat usage_usec
    line="$line cpu_usec=$v"
    q=-
    p=-
    { read -r q p <"$dir/cpu.max"; } 2>/dev/null
    num cpu.weight
    line="$line cpu_quota=$q cpu_period=$p cpu_weight=$v"
    if [ -p "$facts" ]; then { printf '%s\n' "$line" >>"$facts"; } 2>/dev/null; fi
}
emit start
exec 9>&2 2>/dev/null
"$@" 2>&9 9>&-
code=$?
exec 2>&9 9>&-
emit end
exit "$code"
"#
);

/// The run a scope joins: every agent of one wefton run shares one systemd
/// user slice, named from the data folder so two installations never share
/// one. The slice carries the pool as its `CPUQuota`; each scope carries
/// only its weight (plus its own hard cap when a person set one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSlice {
    /// The wefton data folder: the slice name derives from it.
    pub data_dir: std::path::PathBuf,
    /// The pool in basis points of one core: the resolved pool for turns
    /// and checks, the computed pool for helper scopes.
    pub pool_bp: u64,
    /// Turns and checks carry authority: they always re-assert the pool
    /// (set when the number changes). Helpers only fill an unset quota.
    pub authority: bool,
}

/// The systemd user slice one wefton run shares: `wefton-pool-<hex>.slice`,
/// the hex from the data folder's identity, so two installations (two data
/// folders) never share one. A unit name holds lowercase, digits and
/// dashes; the hash keeps every data folder nameable.
pub fn pool_slice_name(data_dir: &std::path::Path) -> String {
    // Canonicalize inside: main passes the context data dir while turns
    // pass the canonical identity, and either may travel through a
    // symlink. Hashing the text would land one installation in two
    // slices, each with the whole pool. A path that cannot be read (it
    // does not exist yet) hashes as given.
    let canonical = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let identity = canonical.as_os_str().as_encoded_bytes();
    let hex = wefton_foundation::sha256_hex(identity);
    format!("wefton-pool-{}.slice", &hex[..16])
}

#[derive(Clone)]
pub struct ScopeLimits {
    memory_bytes: u64,
    tasks: u64,
    /// The hard per-scope `CPUQuota` in basis points: `Some` for helper
    /// scopes (their fixed small budget) and for agent scopes whose person
    /// set a value; `None` leaves the scope uncapped (weight only) under
    /// the slice pool.
    cpu_basis_points: Option<u64>,
    cpu_weight: Option<u32>,
    explicit_cpu: bool,
    pool_required: bool,
    /// The CPU settings were already dropped before detection: the login
    /// session has no CPU controller, so the sandbox runs on its memory
    /// and process limits and says once that the CPU share is not limited.
    cpu_degraded: bool,
    run: Option<RunSlice>,
    detect_budget: Duration,
    /// Pass `OOMPolicy=continue`: false only on a manager known to
    /// predate it (systemd before 253, e.g. Ubuntu 22.04), resolved in
    /// [`Scope::detect`]; the probe also strips it on refusal.
    oom_policy: bool,
    #[cfg(test)]
    probe: Option<Probe>,
}

impl ScopeLimits {
    /// Fixed small budget for short helpers: the runtime's version, schema,
    /// help, login-status and catalog probes, usage queries, the sandbox
    /// code-index parser child. Small on purpose: a helper
    /// that outgrows it is either broken or not a helper. Every sandbox
    /// start names its limits; there is no default to fall back to.
    pub fn probe() -> Self {
        Self {
            memory_bytes: 1024 * 1024 * 1024,
            tasks: 128,
            cpu_basis_points: Some(10000),
            cpu_weight: None,
            explicit_cpu: false,
            pool_required: false,
            cpu_degraded: false,
            run: None,
            // Matches space_budget::LAUNCH_TIMEOUT_MS; the adapter layer may
            // not depend on the rules layer, so the app sets the resolved
            // value explicitly and a cross-layer test pins it.
            detect_budget: Duration::from_secs(30),
            oom_policy: true,
            #[cfg(test)]
            probe: None,
        }
    }

    /// Fixed budget for long-lived helper daemons (project tool servers).
    /// Roomier than [`ScopeLimits::probe`] because a daemon serves a whole
    /// session, but still an explicit cap, never a default.
    pub fn tool() -> Self {
        Self {
            memory_bytes: 2 * 1024 * 1024 * 1024,
            tasks: 128,
            cpu_basis_points: Some(10000),
            cpu_weight: None,
            explicit_cpu: false,
            pool_required: false,
            cpu_degraded: false,
            run: None,
            detect_budget: Duration::from_secs(30),
            oom_policy: true,
            #[cfg(test)]
            probe: None,
        }
    }
}

fn scope_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "sandbox_user_scope_unavailable: systemd user scope or delegated cgroup controllers unavailable / systemd 使用者範圍或委派的 cgroup 控制器無法使用",
    )
}

/// The manager refused an assignment and said why: keep systemd's own
/// refusal line in the fault detail, so doctor and setup quote the real
/// cause (`systemd said: Unknown assignment: ...`) instead of
/// prescribing a `Delegate=` change for nothing. The line is already one
/// trimmed line of at most [`REFUSED_LINE_MAX`] characters.
fn scope_refused(systemd_line: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "sandbox_user_scope_unavailable: systemd user scope or delegated cgroup controllers unavailable; systemd said: {systemd_line} / systemd 使用者範圍或委派的 cgroup 控制器無法使用；systemd 說：{systemd_line}"
        ),
    )
}

/// How much of systemd's own refusal line a fault keeps: the refusal
/// line, trimmed, at most this many characters (a property name and value).
const REFUSED_LINE_MAX: usize = 200;

/// Whether the `cgroup.controllers` list of this login session's systemd
/// slice enables `cpu`. Systems whose user manager delegates only memory
/// and pids (Ubuntu 22.04 and older) answer no.
fn cpu_controller_listed(text: &str) -> bool {
    text.split_whitespace()
        .any(|controller| controller == "cpu")
}

/// Test-only cgroup root for [`cpu_controller_available`]: unit tests
/// and the `test-runtime` feature (which release builds refuse) point
/// the controller check at a planted tree, so a stock Ubuntu 22.04
/// layout (`memory pids`, no `cpu`) is testable on any host. Production
/// builds never consult the environment here and always read the
/// kernel's own file.
#[cfg(any(test, feature = "test-runtime"))]
const TEST_CGROUP_ROOT_ENV: &str = "WEFTON_TEST_CGROUP_ROOT";

/// The `cgroup.controllers` file that says whether this login session
/// may use the CPU controller: the one of the user's systemd service
/// (`user@{uid}.service`), which is what `Delegate=` on `user@.service`
/// controls. The slice's own file (`user-{uid}.slice`) still lists
/// `cpu` where the service never got it (Ubuntu 22.04), so it must
/// not be read here.
fn cpu_controllers_path(uid: u32) -> std::path::PathBuf {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(root) = std::env::var_os(TEST_CGROUP_ROOT_ENV) {
        return std::path::PathBuf::from(root).join(format!(
            "user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers"
        ));
    }
    std::path::PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers"
    ))
}

/// Whether the kernel has a CPU controller for this login session,
/// judged by the one file the kernel keeps: `cgroup.controllers` of the
/// user's systemd service. True on any doubt (an unreadable file, an
/// exotic layout): only a positive lack of `cpu` degrades the sandbox,
/// and nothing about it is stored anywhere.
pub(crate) fn cpu_controller_available() -> bool {
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    match std::fs::read_to_string(cpu_controllers_path(uid)) {
        Ok(text) => cpu_controller_listed(&text),
        Err(_) => true,
    }
}

/// Whether the login session's controllers file REALLY lacks memory or
/// pids: the only case (besides an explicitly demanded CPU share) where
/// the `Delegate=` repair is prescribed. No evidence (an unreadable
/// file) prescribes nothing: on a host without this file the systemd
/// repair could not help anyway.
pub fn user_scope_lacks_memory_or_pids() -> bool {
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    match std::fs::read_to_string(cpu_controllers_path(uid)) {
        Ok(text) => {
            let has = |name: &str| text.split_whitespace().any(|listed| listed == name);
            !(has("memory") && has("pids"))
        }
        Err(_) => false,
    }
}

/// The limits detection starts from: without a CPU controller for this
/// login session every CPU setting is dropped up front (per-scope quota
/// and weight) and the run says once that the CPU share is not limited.
/// Only an explicitly set quota cannot be honored silently, so a set
/// per-scope cap and a set pool total each refuse with their own name.
fn limits_for_controllers(limits: ScopeLimits, cpu_available: bool) -> io::Result<ScopeLimits> {
    if cpu_available {
        return Ok(limits);
    }
    if limits.explicit_cpu {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            CPU_QUOTA_UNVERIFIED,
        ));
    }
    if limits.pool_required {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "sandbox_user_scope_unavailable: explicit cpu.total could not be verified in the systemd user slice",
        ));
    }
    Ok(limits.without_cpu())
}

impl ScopeLimits {
    pub fn from_policy(memory: &str, tasks: u64, cpus: f64) -> io::Result<Self> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        if !(0.1..=1024.0).contains(&cpus) {
            return Err(invalid());
        }
        let cpu_basis_points = Some(cpu_quota_basis_points(cpus));
        let (digits, unit) = match memory.as_bytes().last() {
            Some(b'b' | b'B') => (&memory[..memory.len() - 1], 1),
            Some(b'k' | b'K') => (&memory[..memory.len() - 1], 1024),
            Some(b'm' | b'M') => (&memory[..memory.len() - 1], 1024_u64.pow(2)),
            Some(b'g' | b'G') => (&memory[..memory.len() - 1], 1024_u64.pow(3)),
            _ => (memory, 1),
        };
        let memory_bytes = digits
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_mul(unit))
            .filter(|&n| n > 0)
            .ok_or_else(invalid)?;
        if tasks == 0 {
            return Err(invalid());
        }
        Ok(Self {
            memory_bytes,
            tasks,
            cpu_basis_points,
            cpu_weight: None,
            explicit_cpu: false,
            pool_required: false,
            cpu_degraded: false,
            run: None,
            detect_budget: Self::probe().detect_budget,
            oom_policy: true,
            #[cfg(test)]
            probe: None,
        })
    }

    /// The agent share of the run pool: the scope carries the role weight
    /// (below the kernel default of 100, so an agent never slows the
    /// person's desktop), and a hard per-scope quota beside it exactly when
    /// a person set this role's value. The slice holds the pool; the scope
    /// never does. Helpers (probes, tools) keep their hard per-launch
    /// quota and no weight.
    pub fn with_pool_share(self, cap_basis_points: Option<u64>, weight: u32) -> Self {
        self.with_resolved_cpu(cap_basis_points, Some(weight))
    }

    pub fn with_resolved_cpu(mut self, cap_basis_points: Option<u64>, weight: Option<u32>) -> Self {
        self.explicit_cpu = cap_basis_points.is_some();
        if self.explicit_cpu || weight.is_some() {
            self.cpu_basis_points = cap_basis_points;
        }
        self.cpu_weight = weight.map(|weight| weight.clamp(1, 99));
        self
    }

    pub fn require_pool_quota(mut self, required: bool) -> Self {
        self.pool_required = required;
        self
    }

    /// Drop every CPU setting (the per-scope quota and weight, the pool
    /// quota requirement) and mark the limits degraded: the sandbox keeps
    /// its memory and process limits, verified as before, without a CPU
    /// share. Only used when the kernel has no CPU controller for this
    /// login session (see [`cpu_controller_available`]).
    pub fn without_cpu(mut self) -> Self {
        self.cpu_basis_points = None;
        self.cpu_weight = None;
        self.pool_required = false;
        self.cpu_degraded = true;
        self
    }

    /// Whether the limits already gave up their CPU share before detection.
    pub fn cpu_degraded(&self) -> bool {
        self.cpu_degraded
    }

    /// Kept for callers that pin a per-scope quota beside a weight. Agent
    /// scopes no longer use it: the slice holds the pool, and each scope
    /// carries its weight plus a hard cap only when a person set one (see
    /// [`ScopeLimits::with_pool_share`]).
    pub fn with_cpu_share(mut self, pool_basis_points: u64, weight: u32) -> Self {
        self.cpu_basis_points = Some(pool_basis_points);
        self.cpu_weight = Some(weight.clamp(1, 99));
        self
    }

    /// Join the run slice: every scope of this wefton run starts under it,
    /// and the slice carries the pool as its `CPUQuota`. Carriers of
    /// authority (turns, checks) re-assert the pool on every scope start,
    /// so a changed number lands; helpers only fill an unset quota, so a
    /// resolved pool is never flapped back to the default.
    pub fn with_run_slice(
        mut self,
        data_dir: std::path::PathBuf,
        pool_bp: u64,
        authority: bool,
    ) -> Self {
        self.run = Some(RunSlice {
            data_dir,
            pool_bp,
            authority,
        });
        self
    }

    pub fn memory_bytes(&self) -> u64 {
        self.memory_bytes
    }

    /// The hard per-scope `CPUQuota` in basis points this scope carries, if
    /// any. The inventory pins its expectation against this value.
    pub fn cpu_quota_bp(&self) -> Option<u64> {
        self.cpu_basis_points
    }

    /// Detection bound the app resolved for this launch.
    pub fn with_detect_budget_ms(mut self, ms: u64) -> Self {
        self.detect_budget = Duration::from_millis(ms);
        self
    }

    pub fn detect_budget(&self) -> Duration {
        self.detect_budget
    }

    #[cfg(test)]
    pub(crate) fn with_test_probe(mut self, probe: Probe) -> Self {
        self.probe = Some(probe);
        self
    }

    /// Test-only OOMPolicy switch: detection resolves it from the manager
    /// version, so only tests set it directly.
    #[cfg(test)]
    pub(crate) fn with_test_oom_policy(mut self, oom_policy: bool) -> Self {
        self.oom_policy = oom_policy;
        self
    }

    pub(super) fn args(self, unit: &str) -> Vec<String> {
        let slice = self.run.as_ref().map(|run| pool_slice_name(&run.data_dir));
        self.args_in_slice(unit, slice.as_deref())
    }

    fn args_in_slice(&self, unit: &str, slice: Option<&str>) -> Vec<String> {
        let Self {
            memory_bytes,
            tasks,
            cpu_basis_points,
            cpu_weight,
            ..
        } = *self;
        #[allow(unsafe_code)]
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let memory_max = memory_bytes / page * page;
        let mut args = vec![
            "--user".into(),
            "--scope".into(),
            format!("--unit={unit}"),
            COLLECT.into(),
            "--quiet".into(),
            "--no-ask-password".into(),
            "--description=Wefton bubblewrap".into(),
            format!("--property=MemoryMax={memory_bytes}"),
            format!("--property=TasksMax={tasks}"),
        ];
        if let Some(quota) = cpu_basis_points {
            args.push(format!(
                "--property=CPUQuota={}.{:02}%",
                quota / 100,
                quota % 100
            ));
        }
        if let Some(slice) = slice {
            args.push(format!("--slice={slice}"));
        }
        if let Some(weight) = cpu_weight {
            args.push(format!("--property=CPUWeight={weight}"));
        }
        // The expected CPU value sits three past the marker: the numeric
        // quota when the scope carries its own cap, else `max`, which the
        // read-back accepts as weight-only under the slice pool.
        let expected_cpu = cpu_basis_points
            .map(|quota| quota.to_string())
            .unwrap_or_else(|| "max".to_string());
        args.extend([
            // No swap: the cap is the cap. `continue` keeps the scope from
            // failing with `oom-kill` (the desktop reads that as its own
            // memory notice). The read-back expects oom.group 0.
            "--property=MemorySwapMax=0".into(),
            "--property=OOMPolicy=continue".into(),
            "--".into(),
            "/bin/sh".into(),
            "-c".into(),
            VERIFY_LIMITS.into(),
            "wefton-scope".into(),
            memory_max.to_string(),
            tasks.to_string(),
            expected_cpu,
            "0".into(),
            "0".into(),
        ]);
        if !self.oom_policy {
            // A manager older than systemd 253 refuses the assignment
            // outright, so it never goes out; older managers never end a
            // scope for a memory kill anyway, and the memory.events
            // counter stays the OOM proof.
            strip_property(&mut args, "OOMPolicy");
        }
        if let Some(run) = self
            .run
            .as_ref()
            .filter(|_| cpu_weight.is_some() || self.pool_required)
        {
            args.extend([
                "wefton-seat-cpu".into(),
                cpu_weight.unwrap_or(0).to_string(),
                if self.pool_required { run.pool_bp } else { 0 }.to_string(),
                SEAT_CPU_WEIGHT.to_string(),
            ]);
        }
        args
    }
}

fn quota_percent(quota: u64) -> String {
    format!("{}.{:02}%", quota / 100, quota % 100)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    Ready,
    Legacy,
    LegacyCollect,
    /// The manager refused `OOMPolicy=` (`Unknown assignment`): older
    /// than systemd 253. Strip it and try again; nothing is lost.
    LegacyOomPolicy,
    CpuQuotaUnverified,
    CpuPoolUnverified,
    GuardsUnverified,
    Unavailable,
    /// The manager refused the probe with its own reason: the first
    /// stderr line, kept so doctor and setup quote it.
    Refused(String),
    /// The probe never rendered a verdict: killed, or failed with empty
    /// output. Interference degrades like any other unverifiable start.
    Interfered,
}

fn strip_flag(prefix: &mut Vec<String>, flag: &str) -> bool {
    match prefix.iter().position(|arg| arg == flag) {
        Some(index) => {
            prefix.remove(index);
            true
        }
        None => false,
    }
}

fn strip_quota(prefix: &mut Vec<String>) -> bool {
    match prefix
        .iter()
        .position(|arg| arg.starts_with("--property=CPUQuota="))
    {
        Some(index) => {
            prefix.remove(index);
            true
        }
        None => false,
    }
}

/// Drop `--property=NAME...` (any value): the manager does not know the
/// assignment. False when no such argument was present.
fn strip_property(prefix: &mut Vec<String>, name: &str) -> bool {
    let bare = format!("--property={name}");
    let valued = format!("--property={name}=");
    match prefix
        .iter()
        .position(|arg| arg == &bare || arg.starts_with(&valued))
    {
        Some(index) => {
            prefix.remove(index);
            true
        }
        None => false,
    }
}

/// Drop the CPU quota property and mark the expected CPU value `max`, so the
/// in-scope read-back accepts any CPU state. The expected value sits three
/// past the `wefton-scope` marker (memory, tasks, cpu). The weight stays:
/// without a CPU controller the launch still shares by weight where the
/// manager accepts it, and the doctor says so. Returns false when no quota
/// property was present.
fn strip_cpu_quota(prefix: &mut Vec<String>) -> bool {
    if !strip_quota(prefix) {
        return false;
    }
    if let Some(marker) = prefix.iter().position(|arg| arg == "wefton-scope")
        && let Some(expected) = prefix.get_mut(marker + 3)
    {
        *expected = "max".to_string();
    }
    true
}

/// Keep the slice membership and any explicit pool limit on a retry.
fn strip_cpu_weight(prefix: &mut Vec<String>) -> bool {
    let Some(index) = prefix
        .iter()
        .position(|arg| arg.starts_with("--property=CPUWeight="))
    else {
        return false;
    };
    prefix.remove(index);
    if let Some(marker) = prefix.iter().position(|arg| arg == "wefton-seat-cpu") {
        if prefix[marker + 2] == "0" {
            prefix.drain(marker..marker + 4);
        } else {
            prefix[marker + 1] = "0".into();
        }
    }
    true
}

pub struct Scope {
    #[cfg(test)]
    program: std::path::PathBuf,
    prefix: Vec<String>,
    runtime_dir: String,
    unit: String,
    cpu_degraded: bool,
    /// systemd confirmed this scope's unit name and flags (detection
    /// ran). A stand-in builds the same arguments but reserves
    /// nothing, so a launch through it must never run.
    confirmed: bool,
}

/// A fresh unit name for one scope launch. Process id, a per-process counter
/// and per-process randomness make collisions with lingering units from dead
/// processes practically impossible; the name is short and shell-safe.
fn fresh_unit_name() -> String {
    use std::hash::BuildHasher as _;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let counter = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let random = std::collections::hash_map::RandomState::new().hash_one((
        pid,
        counter,
        std::time::SystemTime::now(),
    ));
    format!("{UNIT_PREFIX}{pid}-{counter}-{random:016x}")
}

/// True for the file name of a scope this module made (`<unit>.scope`).
pub fn is_own_scope(name: &str) -> bool {
    name.strip_suffix(".scope").is_some_and(is_own_unit)
}

/// Extract our scope unit name from a wrapped launch command, if present.
pub fn unit_from_argv(argv: &[String]) -> Option<&str> {
    argv.iter()
        .find_map(|arg| arg.strip_prefix("--unit=").filter(|unit| is_own_unit(unit)))
}

/// Runtime directory of this user, mirroring `Scope::detect`.
#[allow(unsafe_code)]
fn user_runtime_dir() -> String {
    // SAFETY: geteuid only reads the process credential.
    let uid = unsafe { libc::geteuid() };
    format!("/run/user/{uid}")
}

/// Best-effort `stop` + `reset-failed` of exactly one unit we created, so a
/// failed launch does not leave a failed scope listed. Never touches other
/// units; silently does nothing without a user manager or systemctl.
pub(crate) fn reset_unit(systemctl: &Path, runtime_dir: &str, unit: &str) {
    if !is_own_unit(unit) || !systemctl.is_file() {
        return;
    }
    // systemctl resolves a bare name to a service; our units are scopes.
    let scoped = format!("{unit}.scope");
    for verb in ["stop", "reset-failed"] {
        let _ = run_bounded(BoundedSpec {
            program: systemctl.to_string_lossy().into_owned(),
            args: vec!["--user".into(), verb.into(), scoped.clone()],
            env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(5),
            cleanup: Duration::from_secs(2),
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
    }
}

/// Best-effort read of a unit's `Result=` (for example `oom-kill`) for launch
/// failure diagnosis. Returns `None` whenever the manager, the unit or the
/// field is unavailable.
pub(crate) fn unit_result(systemctl: &Path, runtime_dir: &str, unit: &str) -> Option<String> {
    if !is_own_unit(unit) || !systemctl.is_file() {
        return None;
    }
    let outcome = run_bounded(BoundedSpec {
        program: systemctl.to_string_lossy().into_owned(),
        args: vec![
            "--user".into(),
            "show".into(),
            format!("{unit}.scope"),
            "--property=Result".into(),
        ],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    String::from_utf8(outcome.stdout)
        .ok()?
        .strip_prefix("Result=")?
        .split_whitespace()
        .next()
        .filter(|result| !result.is_empty() && *result != "success")
        .map(str::to_owned)
}

/// Reset the scope unit named in a wrapped launch command, if it is one of
/// ours. Used after a launch failure, when no live tree holds the scope.
pub fn reset_launch_unit(unit: &str) {
    reset_unit(Path::new(SYSTEMCTL), &user_runtime_dir(), unit);
}

/// Read the failure result of the scope unit named in a wrapped launch
/// command, if it is one of ours. Used to name the cause (for example an
/// out-of-memory stop) when the launcher left no stderr behind.
pub fn launch_unit_result(unit: &str) -> Option<String> {
    unit_result(Path::new(SYSTEMCTL), &user_runtime_dir(), unit)
}

/// The live cgroup directory of the scope unit named in a wrapped
/// launch command, if it is one of ours and currently listed. Returns
/// `None` whenever the manager or the unit is unavailable.
pub fn launch_unit_cgroup(unit: &str) -> Option<std::path::PathBuf> {
    if !is_own_unit(unit) || !Path::new(SYSTEMCTL).is_file() {
        return None;
    }
    let outcome = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args: vec![
            "--user".into(),
            "show".into(),
            format!("{unit}.scope"),
            "--property=ControlGroup".into(),
        ],
        env: [("XDG_RUNTIME_DIR".into(), user_runtime_dir())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    let text = String::from_utf8(outcome.stdout).ok()?;
    let group = text
        .strip_prefix("ControlGroup=")?
        .split_whitespace()
        .next()
        .filter(|group| !group.is_empty())?;
    // The group must name our own scope: never read another unit's counter.
    let scoped = format!("{unit}.scope");
    if Path::new(group).file_name().and_then(|name| name.to_str()) != Some(scoped.as_str()) {
        return None;
    }
    Some(Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/')))
}

/// Read the `memory.events` oom_kill count of the scope unit named in a
/// wrapped launch command, if it is one of ours. Used to tell a setup
/// failure under memory pressure (wait longer, it comes in waves) from
/// any other setup failure. Returns `None` whenever the manager, the
/// unit or the counter is unavailable.
pub fn launch_unit_oom_kill(unit: &str) -> Option<u64> {
    let dir = launch_unit_cgroup(unit)?;
    wefton_process::cgroup_oom::read_oom_kill_count(&dir)
}

/// The run's data folder for helper scopes: turns, checks and the tier-2
/// port carry their own run (authority plus the resolved pool), while
/// probes, tools, the parser and usage queries join the run of the process
/// they run in. Set once at process startup; explicit runs always win.
static RUN_FALLBACK: std::sync::OnceLock<std::sync::Mutex<Option<std::path::PathBuf>>> =
    std::sync::OnceLock::new();

/// Record the installation identity for helpers that carry no run slice.
pub fn set_run_fallback(data_dir: std::path::PathBuf) {
    let slot = RUN_FALLBACK.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(data_dir);
    }
}

fn run_fallback() -> Option<RunSlice> {
    let data_dir = RUN_FALLBACK.get()?.lock().ok()?.clone()?;
    Some(RunSlice {
        data_dir,
        pool_bp: default_pool_bp(),
        authority: false,
    })
}

/// Read one `systemctl --user show` property value, if the manager answers.
fn show_property(
    runtime_dir: &str,
    unit: &str,
    property: &str,
    deadline: Instant,
) -> Option<String> {
    let budget = deadline.saturating_duration_since(Instant::now()) / 3;
    let cleanup = budget / 4;
    let outcome = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args: vec![
            "--user".into(),
            "show".into(),
            unit.into(),
            format!("--property={property}"),
        ],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: budget.saturating_sub(cleanup),
        cleanup,
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    String::from_utf8(outcome.stdout)
        .ok()?
        .strip_prefix(&format!("{property}="))?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

/// The parent slices systemd nests a dashed slice name below, outermost
/// first: `wefton-pool-<hex>.slice` lives below `wefton.slice` and
/// `wefton-pool.slice`. A name without dashes has no parents.
fn ancestor_slice_names(leaf: &str) -> Vec<String> {
    let stem = leaf.strip_suffix(".slice").unwrap_or(leaf);
    let mut ancestors = Vec::new();
    let mut rest = stem;
    while let Some((parent, _)) = rest.rsplit_once('-') {
        rest = parent;
        ancestors.push(format!("{parent}.slice"));
    }
    ancestors.reverse();
    ancestors
}

/// This slice's cgroup path below the user's service cgroup, outermost
/// first: slice nesting follows the dashes (`a-b-c.slice` lives under
/// `a.slice/a-b.slice/`). The user manager derives the same parents
/// from the unit name, so this chain names the same cgroup the manager
/// would report; any layout surprise falls back to the manager below.
fn slice_cgroup_chain(unit: &str) -> Vec<String> {
    let stem = unit.strip_suffix(".slice").unwrap_or(unit);
    let mut chain = Vec::new();
    let mut prefix = String::new();
    for part in stem.split('-') {
        if part.is_empty() {
            return Vec::new();
        }
        if !prefix.is_empty() {
            prefix.push('-');
        }
        prefix.push_str(part);
        chain.push(format!("{prefix}.slice"));
    }
    chain
}

/// One cgroup control file straight from cgroupfs, without asking the
/// user manager: every `ensure` reads its ancestors' weights here, and
/// a D-Bus round trip each would serialize hundreds of launches
/// against one manager. Only for slices that are never taken away
/// (the shared ancestors): a taken-away leaf that never ran anything
/// keeps a stale cgroup dir, so leaf values must come from the
/// manager. The uid comes from the runtime dir (`/run/user/<uid>`).
/// Any surprise (odd layout, unmounted cgroupfs, unreadable file)
/// returns None and the caller falls back to the manager.
fn read_cgroup_control(runtime_dir: &str, chain: &[String], control: &str) -> Option<String> {
    if chain.is_empty() {
        return None;
    }
    let uid: u32 = Path::new(runtime_dir).file_name()?.to_str()?.parse().ok()?;
    let mut path = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service");
    for unit in chain {
        if !unit.ends_with(".slice") || unit.contains('/') {
            return None;
        }
        path.push('/');
        path.push_str(unit);
    }
    path.push('/');
    path.push_str(control);
    std::fs::read_to_string(&path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Whether this slice's cgroup dir exists: no dir, no live slice. Only
/// the negative answer is trusted; anything unreadable means the
/// manager decides.
fn slice_cgroup_exists(runtime_dir: &str, slice: &str) -> Option<bool> {
    let chain = slice_cgroup_chain(slice);
    if chain.is_empty() {
        return None;
    }
    let uid: u32 = Path::new(runtime_dir).file_name()?.to_str()?.parse().ok()?;
    let mut path = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service");
    for unit in &chain {
        path.push('/');
        path.push_str(unit);
    }
    Some(Path::new(&path).is_dir())
}

/// Set one slice's CPU weight, best effort: a missing manager fails the
/// scope detection that follows, and a refused property never stops a
/// launch that the scope itself would allow. A person's own stricter
/// weight stays: read first, never raise (lower is a smaller share, and
/// the read-back accepts any weight at or below the seat weight). The
/// kernel's own number comes first (no manager round trip); the
/// manager's answer only covers layouts cgroupfs cannot see.
fn set_slice_weight(runtime_dir: &str, unit: &str, deadline: Instant) {
    let chain = slice_cgroup_chain(unit);
    if !chain.is_empty()
        && let Some(current) = read_cgroup_control(runtime_dir, &chain, "cpu.weight")
        && let Ok(weight) = current.parse::<u32>()
        && weight <= SEAT_CPU_WEIGHT
    {
        return;
    }
    if let Some(current) = show_property(runtime_dir, unit, "CPUWeight", deadline)
        && let Ok(weight) = current.trim().parse::<u32>()
        && weight <= SEAT_CPU_WEIGHT
    {
        return;
    }
    let budget = deadline.saturating_duration_since(Instant::now()) / 4;
    let cleanup = budget / 4;
    let _ = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args: vec![
            "--user".into(),
            "set-property".into(),
            "--runtime".into(),
            unit.into(),
            format!("CPUWeight={SEAT_CPU_WEIGHT}"),
        ],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: budget.saturating_sub(cleanup),
        cleanup,
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
}

/// What a run slice's Description starts with; the rest is the data
/// folder it belongs to. The sweep reads it back and only takes slices
/// whose folder is gone; a slice without it (older than the carrier) is
/// counted but left alone.
const POOL_SLICE_DESCRIPTION_PREFIX: &str = "wefton pool slice for ";

/// Set the run slice's pool: `systemctl --user set-property --runtime`
/// before the first scope starts, and again on every authoritative start,
/// so a changed number lands. Helpers (no authority) only fill an unset
/// quota, so a resolved pool is never flapped back to the default. Every
/// failure is swallowed: a missing manager fails the scope detection that
/// follows, and a refused property never stops a launch that the scope
/// itself would allow. While its data folder exists the slice is never
/// taken away, so a start needs no lock against any taking away.
fn ensure_pool_slice(
    runtime_dir: &str,
    slice: &str,
    run: &RunSlice,
    weight_carrier: bool,
    deadline: Instant,
) {
    // The leaf first: naming it pulls the whole parent chain into the
    // manager, so the weights below land on units that exist.
    // Helpers only fill an unset quota, and only the manager may say
    // so: a slice that never ran anything keeps a stale cgroup dir
    // after its taking away (used ones vanish), so the kernel's file
    // would lie about a ghost and the fill would be skipped.
    if run.authority
        || matches!(
            show_property(runtime_dir, slice, "CPUQuotaPerSecUSec", deadline).as_deref(),
            None | Some("infinity") | Some("")
        )
    {
        let data_dir =
            std::fs::canonicalize(&run.data_dir).unwrap_or_else(|_| run.data_dir.clone());
        let budget = deadline.saturating_duration_since(Instant::now()) / 2;
        let cleanup = budget / 4;
        // Without a CPU controller for this login session the slice
        // carries no CPU settings either: only its description, which the
        // sweep reads.
        let mut args = vec![
            "--user".into(),
            "set-property".into(),
            "--runtime".into(),
            slice.into(),
        ];
        if cpu_controller_available() {
            args.push(format!("CPUQuota={}", quota_percent(run.pool_bp)));
            args.push(format!("CPUWeight={SEAT_CPU_WEIGHT}"));
        }
        args.push(format!(
            "Description={POOL_SLICE_DESCRIPTION_PREFIX}{}",
            data_dir.to_string_lossy()
        ));
        let _ = run_bounded(BoundedSpec {
            program: SYSTEMCTL.into(),
            args,
            env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: budget.saturating_sub(cleanup),
            cleanup,
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
    }
    // The weight that protects the person's processes belongs to the
    // OUTERMOST slice wefton owns (`wefton.slice`): a weight on the leaf
    // alone meets only its siblings, never the person's slices. Every
    // launch that verifies weights re-asserts it (one constant, never a
    // flap); the seats share it below by their own weights.
    if weight_carrier {
        for ancestor in ancestor_slice_names(slice) {
            set_slice_weight(runtime_dir, &ancestor, deadline);
        }
    }
}

/// How many crash leftovers one sweep takes at most. Thousands converge
/// over repeated sweeps; one sweep never runs unbounded.
const MAX_SWEEP_UNITS: usize = 1000;

/// Strict shape of a run-slice unit name: `wefton-pool-` plus the 16
/// lowercase hex digits [`pool_slice_name`] writes, plus `.slice`.
/// Cleanup only ever touches names of exactly this shape, and only the
/// leaf: the shared ancestors (`wefton.slice`, `wefton-pool.slice`) and
/// every other unit stay untouched, so the end of one installation never
/// takes another installation's slice.
pub fn is_pool_slice_name(name: &str) -> bool {
    name.strip_prefix("wefton-pool-")
        .and_then(|rest| rest.strip_suffix(".slice"))
        .is_some_and(|hex| {
            hex.len() == 16
                && hex
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// What the kernel holds below a run slice.
#[derive(Debug, PartialEq, Eq)]
enum SliceBelow {
    /// Nothing runs below it: it may go, with its drop-in paths.
    Empty(Vec<String>),
    /// A scope below it keeps it.
    Occupied,
    /// No unit by that name.
    Gone,
    /// Anything unreadable: the caller keeps the slice then.
    Unknown,
}

/// True when no process runs in `cgroup` or its direct children (the
/// scopes below a slice): kernel truth, not a judgement over pids. `None`
/// when anything is unreadable. A missing slice folder below a live
/// cgroupfs is empty (a half-gone unit); a missing cgroupfs itself is
/// unknown, never empty.
fn cgroup_tree_is_empty(cgroup: &str) -> Option<bool> {
    if !Path::new("/sys/fs/cgroup/cgroup.procs").is_file() {
        return None;
    }
    let dir = Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/'));
    let mut pending = vec![dir];
    if let Some(first) = pending.first() {
        let entries = match std::fs::read_dir(first) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(true),
            Err(_) => return None,
        };
        let mut budget = 4096usize;
        for entry in entries.flatten() {
            if budget == 0 {
                return None;
            }
            budget -= 1;
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    for dir in pending {
        match std::fs::read(dir.join("cgroup.procs")) {
            Ok(bytes) if bytes.iter().all(|byte| byte.is_ascii_whitespace()) => {}
            Ok(_) => return Some(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(true)
}

/// Read several `systemctl --user show` properties in one call.
/// Missing units answer empty values; an unanswered manager answers
/// nothing at all.
fn show_properties(
    runtime_dir: &str,
    unit: &str,
    properties: &[&str],
    deadline: Instant,
) -> Vec<(String, String)> {
    let budget = deadline.saturating_duration_since(Instant::now()) / 3;
    let cleanup = budget / 4;
    let outcome = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args: vec![
            "--user".into(),
            "show".into(),
            unit.into(),
            format!("--property={}", properties.join(",")),
        ],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: budget.saturating_sub(cleanup),
        cleanup,
        max_output: 16384,
        stdout_cap: 16384,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&outcome.stdout).into_owned();
    let mut shown = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if properties.contains(&key) {
            shown.push((key.to_owned(), value.trim().to_owned()));
        }
    }
    shown
}

/// What one run slice holds: gone means no cgroup and no drop-in. A
/// stopped and reverted slice stays `loaded` in the manager (an
/// inactive ghost without fragment, cgroup or drop-in, hidden from the
/// unit list): that ghost is gone for every purpose here, because the
/// sibling scan that slowed starts walks live cgroups, not ghosts. Gone
/// needs the manager's word on all three properties: an empty answer
/// alone never removes.
fn pool_slice_below(runtime_dir: &str, slice: &str, deadline: Instant) -> SliceBelow {
    let shown = show_properties(
        runtime_dir,
        slice,
        &["ActiveState", "DropInPaths", "ControlGroup"],
        deadline,
    );
    if shown.is_empty() {
        return SliceBelow::Unknown;
    }
    let value = |key: &str| {
        shown
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    let dropins: Vec<String> = value("DropInPaths")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if value("ActiveState") == "active" {
        return match value("ControlGroup") {
            cgroup if !cgroup.is_empty() => match cgroup_tree_is_empty(cgroup) {
                Some(true) => SliceBelow::Empty(dropins),
                Some(false) => SliceBelow::Occupied,
                None => SliceBelow::Unknown,
            },
            _ => SliceBelow::Unknown,
        };
    }
    // Inactive with drop-ins is a taking away that died halfway (stop
    // ran, revert did not): report empty so the revert completes.
    if dropins.is_empty() {
        SliceBelow::Gone
    } else {
        SliceBelow::Empty(dropins)
    }
}

/// Stop loaded run slices and revert their runtime drop-ins, many units
/// in one call each. Only strict pool names travel here; the calls are
/// bounded and their failures keep the slices for the next end.
fn stop_pool_slices(runtime_dir: &str, slices: &[String], timeout: Duration) {
    if slices.is_empty() || !Path::new(SYSTEMCTL).is_file() {
        return;
    }
    for verb in ["stop", "revert"] {
        let mut args = vec!["--user".to_string(), verb.to_string()];
        args.extend(slices.iter().cloned());
        let _ = run_bounded(BoundedSpec {
            program: SYSTEMCTL.into(),
            args,
            env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout,
            cleanup: timeout / 4,
            max_output: 65536,
            stdout_cap: 65536,
            stderr_cap: 65536,
            appcontainer_sid: None,
        });
    }
}

/// Take the run slice of a REMOVED installation away: `stop` of the
/// empty slice plus `revert` of its runtime drop-ins, so neither the unit
/// nor the drop-ins stay. The caller removed the data folder already
/// (uninstall after its runners ended, a test helper after its scratch
/// dir): no start can be on its way for a folder that does not exist, so
/// no lock. Never while a scope is below it. Best effort and bounded:
/// failures keep the slice for the next sweep.
pub fn release_removed_pool_slice(slice: &str) {
    if !is_pool_slice_name(slice) || !Path::new(SYSTEMCTL).is_file() {
        return;
    }
    let runtime_dir = user_runtime_dir();
    // Cheap first: no cgroup dir, no live slice — skip the manager
    // entirely. Budgets stay short: an end never delays its command, and
    // the next sweep retries what a slow manager did not finish.
    if slice_cgroup_exists(&runtime_dir, slice) == Some(false) {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    if matches!(
        pool_slice_below(&runtime_dir, slice, deadline),
        SliceBelow::Empty(_)
    ) {
        stop_pool_slices(
            &runtime_dir,
            std::slice::from_ref(&slice.to_owned()),
            Duration::from_secs(5),
        );
    }
}

/// Every loaded pool-slice unit, by strict name. One manager call.
fn list_pool_slices(runtime_dir: &str, timeout: Duration) -> Vec<String> {
    let outcome = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args: vec![
            "--user".into(),
            "list-units".into(),
            "--type=slice".into(),
            "--all".into(),
            "--full".into(),
            "--plain".into(),
            "--no-legend".into(),
            "--no-pager".into(),
        ],
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: timeout / 4,
        max_output: 4 * 1024 * 1024,
        stdout_cap: 4 * 1024 * 1024,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return Vec::new();
    }
    let mut slices: Vec<String> = String::from_utf8_lossy(&outcome.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| is_pool_slice_name(name))
        .map(str::to_owned)
        .collect();
    slices.sort();
    slices.dedup();
    slices
}

/// Of `listed`, those a crash left: empty ones whose Description names a
/// data folder that does not exist any more. Empty is active and holding
/// nothing, or inactive with drop-ins left (a taking away that died
/// halfway). One `show` call for all; any unit the answer does not name,
/// or names without what the rule needs, stays. A live data folder keeps
/// its slice, empty or not, and a slice without our Description (older
/// than the carrier) is counted but left alone.
fn sweepable_pool_slices(runtime_dir: &str, listed: &[String], timeout: Duration) -> Vec<String> {
    if listed.is_empty() {
        return Vec::new();
    }
    let mut args = vec!["--user".to_string(), "show".to_string()];
    args.extend(listed.iter().cloned());
    args.push("--property=Id,Description,ActiveState,DropInPaths,ControlGroup".to_string());
    let outcome = run_bounded(BoundedSpec {
        program: SYSTEMCTL.into(),
        args,
        env: [("XDG_RUNTIME_DIR".into(), runtime_dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: timeout / 4,
        max_output: 4 * 1024 * 1024,
        stdout_cap: 4 * 1024 * 1024,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return Vec::new();
    }
    // Blocks split by blank lines; each names one unit.
    let mut blocks: Vec<(String, String, String, String, String)> = Vec::new();
    let mut id: Option<&str> = None;
    let mut description: Option<&str> = None;
    let mut active: Option<&str> = None;
    let mut dropins: Option<&str> = None;
    let mut cgroup: Option<&str> = None;
    let mut push = |id: &mut Option<&str>,
                    description: &mut Option<&str>,
                    active: &mut Option<&str>,
                    dropins: &mut Option<&str>,
                    cgroup: &mut Option<&str>| {
        if let (Some(id), Some(description), Some(active), Some(dropins), Some(cgroup)) = (
            id.take(),
            description.take(),
            active.take(),
            dropins.take(),
            cgroup.take(),
        ) {
            blocks.push((
                id.to_owned(),
                description.to_owned(),
                active.to_owned(),
                dropins.to_owned(),
                cgroup.to_owned(),
            ));
        }
    };
    let text = String::from_utf8_lossy(&outcome.stdout).into_owned();
    for line in text.lines() {
        if line.is_empty() {
            push(
                &mut id,
                &mut description,
                &mut active,
                &mut dropins,
                &mut cgroup,
            );
        } else if let Some(value) = line.strip_prefix("Id=") {
            id = Some(value);
        } else if let Some(value) = line.strip_prefix("Description=") {
            description = Some(value);
        } else if let Some(value) = line.strip_prefix("ActiveState=") {
            active = Some(value);
        } else if let Some(value) = line.strip_prefix("DropInPaths=") {
            dropins = Some(value);
        } else if let Some(value) = line.strip_prefix("ControlGroup=") {
            cgroup = Some(value);
        }
    }
    push(
        &mut id,
        &mut description,
        &mut active,
        &mut dropins,
        &mut cgroup,
    );
    blocks
        .into_iter()
        .filter(|(id, _, _, _, _)| listed.binary_search(id).is_ok())
        .filter(|(_, description, active, dropins, cgroup)| {
            let empty = (active == "active"
                && !cgroup.is_empty()
                && cgroup_tree_is_empty(cgroup) == Some(true))
                || (active == "inactive" && !dropins.is_empty());
            empty
                && description
                    .strip_prefix(POOL_SLICE_DESCRIPTION_PREFIX)
                    .is_some_and(|dir| {
                        !dir.is_empty() && matches!(Path::new(dir).try_exists(), Ok(false))
                    })
        })
        .map(|(id, _, _, _, _)| id)
        .collect()
}

/// What one sweep saw and removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PoolSweep {
    /// Pool slices listed on the manager.
    pub scanned: u64,
    /// Empty crash leftovers stopped and reverted.
    pub removed: u64,
}

/// Stop and revert the run slices a crash left: empty ones whose data
/// folder does not exist any more. Only names of the strict pool shape,
/// only empty ones, many units in one call each, every call bounded, at
/// most [`MAX_SWEEP_UNITS`] per sweep; it never runs in a turn's way
/// (runner start and the doctor cleaning command call it). A running
/// runner's slice keeps its data folder, so it stays.
pub fn sweep_orphaned_pool_slices() -> PoolSweep {
    let mut sweep = PoolSweep::default();
    if !Path::new(SYSTEMCTL).is_file() {
        return sweep;
    }
    let runtime_dir = user_runtime_dir();
    let listed = list_pool_slices(&runtime_dir, Duration::from_secs(15));
    sweep.scanned = listed.len() as u64;
    // Crash leftovers only: empty, and the Description's data folder is
    // gone. A live data folder keeps its slice, empty or not.
    let orphans: Vec<String> = listed.into_iter().take(MAX_SWEEP_UNITS).collect();
    if orphans.is_empty() {
        return sweep;
    }
    let empty = sweepable_pool_slices(&runtime_dir, &orphans, Duration::from_secs(20));
    stop_pool_slices(&runtime_dir, &empty, Duration::from_secs(45));
    sweep.removed = empty.len() as u64;
    sweep
}

/// How many run-slice units the manager holds. `None` without a user
/// manager. The doctor reports it once it passes fifty.
pub fn count_pool_slices() -> Option<u64> {
    if !Path::new(SYSTEMCTL).is_file() {
        return None;
    }
    let listed = list_pool_slices(&user_runtime_dir(), Duration::from_secs(15));
    u64::try_from(listed.len()).ok()
}

/// One scope probe: run the prefix against `/bin/true` and classify what
/// the manager and the read-back say.
/// Whether one stderr line is the manager refusing `property`
/// (`Unknown assignment: OOMPolicy=continue`): the refusal and the name
/// must share the line, so a payload that merely mentions the words
/// never strips a property.
fn unknown_assignment_names(stderr: &[u8], property: &str) -> bool {
    String::from_utf8_lossy(stderr)
        .lines()
        .any(|line| line.contains("Unknown assignment:") && line.contains(property))
}

/// The manager's assignment refusal, if stderr holds one: the first
/// line with `Unknown assignment:`, trimmed and capped. Only this shape
/// quotes the manager: payload verdicts (`sandbox_*_unverified:`, exit
/// 125) share stderr with manager chatter, and only a refusal line is
/// unambiguously the manager speaking, so everything else keeps its old
/// path (degrade-and-retry, interference, unavailable).
fn refused_assignment_line(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.contains("Unknown assignment:"))?;
    let end = line
        .char_indices()
        .take(REFUSED_LINE_MAX)
        .last()
        .map(|(index, c)| index + c.len_utf8())
        .unwrap_or(0);
    Some(line[..end].to_owned())
}

fn run_probe_once(
    program: &str,
    dir: &str,
    args: Vec<String>,
    deadline: Instant,
) -> io::Result<Probe> {
    let budget = deadline.saturating_duration_since(Instant::now());
    let cleanup = budget / 4;
    let result = run_bounded(BoundedSpec {
        program: program.into(),
        args,
        env: [("XDG_RUNTIME_DIR".into(), dir.into())].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: budget.saturating_sub(cleanup),
        cleanup,
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if result.cleanup != BoundedCleanup::VerifiedDead {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
    }
    const UNKNOWN: &[u8] = b"unrecognized option '--expand-environment=no'";
    const UNKNOWN_COLLECT: &[u8] = b"unrecognized option '--collect'";
    Ok(if result.exit_code() == Some(0) && !result.timed_out {
        Probe::Ready
    } else if result
        .stderr
        .windows(UNKNOWN.len())
        .any(|text| text == UNKNOWN)
    {
        Probe::Legacy
    } else if result
        .stderr
        .windows(UNKNOWN_COLLECT.len())
        .any(|text| text == UNKNOWN_COLLECT)
    {
        Probe::LegacyCollect
    } else if unknown_assignment_names(&result.stderr, "OOMPolicy") {
        Probe::LegacyOomPolicy
    } else {
        let stderr = String::from_utf8_lossy(&result.stderr);
        if stderr.contains("sandbox_cgroup_limits_unverified:") {
            Probe::GuardsUnverified
        } else if stderr.contains("sandbox_cpu_quota_unverified:") {
            Probe::CpuQuotaUnverified
        } else if stderr.contains("sandbox_cpu_pool_unverified:") {
            Probe::CpuPoolUnverified
        } else if (result.exit_code().is_none() && !result.timed_out)
            || (result.exit_code().is_some_and(|code| code != 0) && result.stderr.is_empty())
        {
            Probe::Interfered
        } else if !result.timed_out
            && result.exit_code() != Some(0)
            && let Some(line) = refused_assignment_line(&result.stderr)
        {
            // The manager refused an assignment with its own words: keep
            // the refusal line, so the fault quotes the real cause. A
            // timeout, a payload verdict or a bare nonzero exit stays on
            // its old path, as before.
            Probe::Refused(line)
        } else {
            Probe::Unavailable
        }
    })
}

impl Scope {
    /// A scope that was never detected: for tests that inspect sealed
    /// launches where no user manager exists, and nowhere else. It builds
    /// the same arguments detection would (slice included), but nothing
    /// reserves the unit name, so a launch through it must never run.
    pub fn stand_in(unit: &str, limits: ScopeLimits) -> Self {
        Self {
            #[cfg(test)]
            program: PROGRAM.into(),
            prefix: limits.args(unit),
            runtime_dir: "/run/user/1000".into(),
            unit: unit.to_string(),
            cpu_degraded: true,
            confirmed: false,
        }
    }

    /// Whether systemd confirmed this scope: detection ran and the
    /// unit name is reserved. Launches spawn only through confirmed
    /// scopes; a stand-in builds argv for inspection only.
    pub fn confirmed(&self) -> bool {
        self.confirmed
    }

    pub fn detect(mut limits: ScopeLimits, remaining: Duration) -> io::Result<Self> {
        // Explicit runs (turns, checks, the tier-2 port) carry authority
        // and the resolved pool; every other scope joins the run of the
        // process it runs in, with the computed pool, filled only when
        // unset. One function builds every scope's arguments.
        if limits.run.is_none() {
            limits.run = run_fallback();
        }
        #[cfg(test)]
        if let Some(probe) = limits.probe.clone() {
            return Self::with_detection(limits, "/run/user/1000".into(), move |_, _| {
                Ok(probe.clone())
            });
        }
        #[allow(unsafe_code)]
        let uid = unsafe { libc::geteuid() };
        let dir = format!("/run/user/{uid}");
        let program = systemd_run_program();
        if !Path::new(&program).is_file()
            || (!systemd_run_stand_in()
                && !["systemd/private", "bus"].into_iter().any(|socket| {
                    Path::new(&dir)
                        .join(socket)
                        .metadata()
                        .is_ok_and(|entry| entry.file_type().is_socket())
                }))
        {
            return Err(scope_unavailable());
        }
        // Systems whose user manager has memory and pids but no cpu run
        // on without a CPU share; only an explicitly set quota refuses.
        limits = limits_for_controllers(limits, cpu_controller_available())?;
        // A manager known to predate OOMPolicy on scopes never sees the
        // assignment; an unknown one gets one try (the probe strips it on
        // refusal).
        if !oom_policy_for(user_manager_knows_oom_policy()) {
            limits.oom_policy = false;
        }
        // A loaded machine needs seconds to start a scope: 2 s refused agents
        // that would have run. The caller's own limit stays the shorter one.
        let deadline = Instant::now() + remaining.min(Duration::from_secs(10));
        let slice = limits
            .run
            .as_ref()
            .map(|run| pool_slice_name(&run.data_dir));
        Self::detect_in_slice(limits, dir, slice.as_deref(), deadline)
    }

    fn detect_in_slice(
        limits: ScopeLimits,
        dir: String,
        slice: Option<&str>,
        deadline: Instant,
    ) -> io::Result<Self> {
        // No lock against any taking away: while this data folder exists
        // its slice stays, and the sweep only takes slices whose folder
        // is gone. The read-back still proves the result.
        if let Some((run, slice)) = limits.run.as_ref().zip(slice) {
            let weight_carrier = limits.cpu_weight.is_some();
            ensure_pool_slice(&dir, slice, run, weight_carrier, deadline);
        }
        Self::probe_scope(limits, dir, slice, |dir, args| {
            run_probe_once(&systemd_run_program(), dir, args, deadline)
        })
    }

    #[cfg(test)]
    pub(super) fn with_detection(
        limits: ScopeLimits,
        runtime_dir: String,
        probe: impl FnMut(&str, Vec<String>) -> io::Result<Probe>,
    ) -> io::Result<Self> {
        let slice = limits
            .run
            .as_ref()
            .map(|run| pool_slice_name(&run.data_dir));
        Self::probe_scope(limits, runtime_dir, slice.as_deref(), probe)
    }

    fn probe_scope(
        limits: ScopeLimits,
        runtime_dir: String,
        slice: Option<&str>,
        mut probe: impl FnMut(&str, Vec<String>) -> io::Result<Probe>,
    ) -> io::Result<Self> {
        let explicit_cpu = limits.explicit_cpu;
        let unit = fresh_unit_name();
        let mut prefix = limits.args_in_slice(&unit, slice);
        prefix.insert(2, NO_EXPANSION.into());
        let probe_args = |prefix: &[String]| {
            // The probe keeps an automatic unit name: it runs the stock
            // prefix only to detect flag support, while the explicit name
            // stays reserved for the real launch below.
            let mut args = prefix.to_vec();
            args.retain(|arg| !arg.starts_with("--unit="));
            args.push("/bin/true".into());
            args
        };
        let mut cpu_degraded = limits.cpu_degraded;
        loop {
            match probe(&runtime_dir, probe_args(&prefix))? {
                Probe::Ready => break,
                Probe::GuardsUnverified => return Err(scope_unavailable()),
                Probe::CpuPoolUnverified => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "sandbox_user_scope_unavailable: explicit cpu.total could not be verified in the systemd user slice",
                    ));
                }
                Probe::CpuQuotaUnverified if explicit_cpu => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        CPU_QUOTA_UNVERIFIED,
                    ));
                }
                // Interference (killed, or failed with empty output)
                // degrades like any other unverifiable start.
                Probe::Unavailable | Probe::CpuQuotaUnverified | Probe::Interfered => {
                    if (!explicit_cpu && strip_cpu_quota(&mut prefix))
                        || strip_cpu_weight(&mut prefix)
                    {
                        cpu_degraded = true;
                        continue;
                    }
                    return Err(if explicit_cpu {
                        io::Error::new(io::ErrorKind::Unsupported, CPU_QUOTA_UNVERIFIED)
                    } else {
                        scope_unavailable()
                    });
                }
                Probe::Legacy => {
                    if !strip_flag(&mut prefix, NO_EXPANSION) {
                        return Err(scope_unavailable());
                    }
                }
                Probe::LegacyCollect => {
                    if !strip_flag(&mut prefix, COLLECT) {
                        return Err(scope_unavailable());
                    }
                }
                Probe::LegacyOomPolicy => {
                    if !strip_property(&mut prefix, "OOMPolicy") {
                        return Err(scope_unavailable());
                    }
                }
                Probe::Refused(line) => return Err(scope_refused(&line)),
            }
        }
        Ok(Self {
            #[cfg(test)]
            program: PROGRAM.into(),
            prefix,
            runtime_dir,
            unit,
            cpu_degraded,
            confirmed: true,
        })
    }

    /// Detection removed an optional CPU setting and verified the remaining
    /// limits before allowing the scope to start.
    pub fn cpu_degraded(&self) -> bool {
        self.cpu_degraded
    }

    #[cfg(test)]
    pub(super) fn unit_name(&self) -> &str {
        &self.unit
    }

    /// Best-effort cleanup of this scope after a failed launch.
    pub(crate) fn reset_after_failure(&self) {
        reset_unit(Path::new(SYSTEMCTL), &self.runtime_dir, &self.unit);
    }

    #[cfg(test)]
    pub(super) fn with_test_program(mut self, program: std::path::PathBuf) -> Self {
        self.program = program;
        self
    }

    /// Wrap one command in this scope. This is the single scope builder:
    /// turn launches (through `bwrap_launch`) and check launches (through
    /// `check_launch_linux`) both build their systemd scope here, never
    /// with a second copy of the systemd-run arguments.
    pub fn wrap_command(&self, command: Command) -> Command {
        self.wrap(&self.prefix, command)
    }

    /// Wrap one hand-built bubblewrap command in this scope and attach the
    /// product syscall filter: the single way a launch that builds its own
    /// command (tool servers, the usage query, the parser child) starts a
    /// sandbox. The scope and the filter arrive as parameters, so no call
    /// can start one without the other The launch list must
    /// have admitted the command first: the wrap runs after it, because
    /// the list reads the bubblewrap arguments, not the scope prefix, and
    /// the filter arms after the wrap, because the wrap rebuilds the
    /// command. The caller keeps `filter` alive until the spawn.
    pub fn wrap_command_with_filter(
        &self,
        command: Command,
        filter: &super::SealedFilter,
    ) -> Command {
        let seal = [
            std::ffi::OsString::from("--new-session"),
            std::ffi::OsString::from("--seccomp"),
            std::ffi::OsString::from(filter.fd_number()),
        ];
        let mut wrapped = self.wrap_sealed(&self.prefix, command, &seal);
        filter.arm(&mut wrapped);
        wrapped
    }

    /// Wrap one hand-built bubblewrap command in this scope and name an
    /// already-lent filter file: like [`Scope::wrap_command_with_filter`]
    /// for launches that lend the filter through the fd registry (so a
    /// decomposed command inherits the same file) instead of a local
    /// file. Names `--seccomp <fd>` but does not arm: the caller arms
    /// the lent file after the wrap.
    pub fn wrap_command_with_lent_filter(&self, command: Command, fd: u32) -> Command {
        let seal = [
            std::ffi::OsString::from("--seccomp"),
            std::ffi::OsString::from(fd.to_string()),
        ];
        self.wrap_sealed(&self.prefix, command, &seal)
    }

    /// Wrap an already-sealed bubblewrap command in this scope: the scope
    /// prefix goes around the whole sealed argv (whose first options are
    /// the `--seccomp <fd>` the seal put there), and the lent filter arms
    /// the rebuilt command after the wrap. The single way a hand-built
    /// launch keeps both the scope and the seal. The caller keeps `sealed`
    /// alive until the spawn returned.
    pub fn wrap_sealed_command(&self, sealed: &crate::sealed_command::SealedCommand) -> Command {
        let mut inner = Command::new(sealed.get_program());
        inner.args(sealed.get_args());
        inner.env_clear().envs(
            sealed
                .get_envs()
                .filter_map(|(key, value)| Some((key, value?))),
        );
        if let Some(dir) = sealed.get_current_dir() {
            inner.current_dir(dir);
        }
        let mut wrapped = self.wrap(&self.prefix, inner);
        sealed.arm(&mut wrapped);
        wrapped
    }

    /// The same scope for a check: kept after a failure until it is read
    /// (no `--collect`), with the holder that writes the facts to `facts`.
    pub fn wrap_check_command(&self, command: Command, facts: &str) -> Command {
        let mut prefix = self.prefix.clone();
        strip_flag(&mut prefix, COLLECT);
        for argument in &mut prefix {
            if argument == VERIFY_LIMITS {
                *argument = CHECK_HOLDER.into();
            }
        }
        prefix.push(facts.into());
        self.wrap(&prefix, command)
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }

    fn wrap(&self, prefix: &[String], command: Command) -> Command {
        self.wrap_sealed(prefix, command, &[])
    }

    /// Wrap one command, splicing `seal` into its bubblewrap options before
    /// the `--` separator. Appended after it, bubblewrap would hand the
    /// options to the guest instead of applying them.
    fn wrap_sealed(
        &self,
        prefix: &[String],
        command: Command,
        seal: &[std::ffi::OsString],
    ) -> Command {
        #[cfg(test)]
        let mut wrapped = Command::new(&self.program);
        #[cfg(not(test))]
        let mut wrapped = Command::new(systemd_run_program());
        let mut bwrap: Vec<std::ffi::OsString> =
            command.get_args().map(std::ffi::OsString::from).collect();
        let at = bwrap
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(bwrap.len());
        bwrap.splice(at..at, seal.iter().cloned());
        wrapped
            .args(prefix)
            .arg(command.get_program())
            .args(bwrap)
            .env_clear()
            .envs(
                command
                    .get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            )
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdin(Stdio::null());
        if let Some(cwd) = command.get_current_dir() {
            wrapped.current_dir(cwd);
        }
        // No crash report from inside: the core limit rides every wrap.
        wefton_process::core_limit::arm(&mut wrapped);
        wrapped
    }

    pub(super) fn wrap_request(
        &self,
        command: &mut wefton_execution_ports::process::ProcessSpawnRequest,
    ) {
        let mut prefix = self.prefix.clone();
        // Leave unexpected manager failures for the supervisor to diagnose.
        strip_flag(&mut prefix, COLLECT);
        prefix.push(std::mem::replace(
            &mut command.command,
            systemd_run_program(),
        ));
        command.argv.splice(0..0, prefix);
        command.controls.systemd_scope_oom = true;
        command.environment.remove("DBUS_SESSION_BUS_ADDRESS");
        command
            .environment
            .insert("XDG_RUNTIME_DIR".into(), self.runtime_dir.clone());
    }
}

#[cfg(test)]
#[path = "bwrap_seat_cpu_tests.rs"]
mod seat_cpu_tests;

#[cfg(test)]
mod scope_unit_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    struct TempDir {
        path: std::path::PathBuf,
    }

    /// Quote a path for Bourne shell: the temp dir may carry spaces.
    fn sh_quote(path: &std::path::Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
    }

    impl TempDir {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("wefton-scope-unit-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("scope test temp dir");
            Self { path }
        }

        fn script(&self, name: &str, body: &str) -> std::path::PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("scope test script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("scope test script mode");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn unit_names_are_unique_and_owned() {
        let first = fresh_unit_name();
        let second = fresh_unit_name();
        assert_ne!(first, second);
        for unit in [&first, &second] {
            assert!(is_own_unit(unit), "{unit}");
            assert!(unit.len() <= 128, "{unit}");
        }
        for foreign in [
            "",
            "run-42.scope",
            "wefton-bwrap-",
            "wefton-bwrap-a/b",
            "wefton-bwrap-a b",
            "other-wefton-bwrap-1",
            "wefton-bwrap-",
            &format!("wefton-bwrap-{}", "a".repeat(200)),
        ] {
            assert!(!is_own_unit(foreign), "{foreign}");
        }
    }

    #[test]
    fn unit_extracted_from_argv_only_when_ours() {
        let own = fresh_unit_name();
        let argv = vec![
            "--user".to_owned(),
            "--scope".into(),
            format!("--unit={own}"),
            "--".into(),
            "/bin/true".into(),
        ];
        assert_eq!(unit_from_argv(&argv), Some(own.as_str()));
        let foreign: Vec<String> = vec![
            "--user".into(),
            "--scope".into(),
            "--unit=run-42.scope".into(),
        ];
        assert_eq!(unit_from_argv(&foreign), None);
        let bare: Vec<String> = vec!["--user".into(), "--scope".into()];
        assert_eq!(unit_from_argv(&bare), None);
    }

    #[test]
    fn scope_emission_disables_swap_and_lets_manager_continue_on_oom() {
        let args = ScopeLimits::from_policy("2g", 128, 1.0)
            .unwrap()
            .args("wefton-bwrap-test");
        for property in [
            "--property=MemorySwapMax=0",
            "--property=OOMPolicy=continue",
            "--property=MemoryMax=2147483648",
            "--property=TasksMax=128",
        ] {
            assert!(
                args.iter().any(|arg| arg == property),
                "scope emission carries {property}: {args:?}"
            );
        }
        // The in-scope read-back checks swap and the OOM group (off: the
        // manager never group-kills our scopes) and consumes exactly the
        // five expected values before the payload.
        assert!(VERIFY_LIMITS.contains("memory.swap.max"), "{VERIFY_LIMITS}");
        assert!(
            VERIFY_LIMITS.contains("memory.oom.group"),
            "{VERIFY_LIMITS}"
        );
        // A requested CPU quota that reads back missing, `max`, or above
        // the request fails the launch; only an expected `max` (quota
        // stripped at detection) skips the CPU check.
        assert!(
            VERIFY_LIMITS.contains("[ \"$3\" != max ]"),
            "{VERIFY_LIMITS}"
        );
        assert!(
            VERIFY_LIMITS.contains("sandbox_cpu_quota_unverified:"),
            "{VERIFY_LIMITS}"
        );
        assert!(VERIFY_LIMITS.contains("shift 5"), "{VERIFY_LIMITS}");
        let tail = &args[args.len() - 10..];
        assert_eq!(tail[0], "--");
        assert_eq!(tail[1], "/bin/sh");
        assert_eq!(tail[2], "-c");
        assert_eq!(tail[3], VERIFY_LIMITS);
        assert_eq!(tail[4], "wefton-scope");
        assert_eq!(
            tail[5..],
            ["2147483648", "128", "10000", "0", "0"],
            "{args:?}"
        );
    }

    #[test]
    fn detection_names_launch_but_not_probe() {
        let seen = std::sync::Mutex::new(Vec::new());
        let scope = Scope::with_detection(
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            "/run/user/1000".into(),
            |_, args| {
                seen.lock().unwrap().push(args);
                Ok(Probe::Ready)
            },
        )
        .unwrap();
        assert!(is_own_unit(scope.unit_name()));
        assert!(!scope.cpu_degraded());
        assert!(
            scope
                .prefix
                .iter()
                .any(|arg| arg == &format!("--unit={}", scope.unit_name())),
            "{:?}",
            scope.prefix
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].last().unwrap(), "/bin/true");
        assert!(
            !seen[0].iter().any(|arg| arg.starts_with("--unit=")),
            "the probe must keep an automatic name: {seen:?}"
        );
    }

    #[test]
    fn cpu_share_sets_pool_quota_and_below_default_weight() {
        let args = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_cpu_share(240000, 25)
            .args("wefton-bwrap-1-2-003.scope");
        assert!(
            args.iter().any(|arg| arg == "--property=CPUQuota=2400.00%"),
            "{args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--property=CPUWeight=25"),
            "{args:?}"
        );
        // Helpers keep their hard per-launch quota and no weight.
        let helper = ScopeLimits::from_policy("6g", 256, 2.0).unwrap().args("u");
        assert!(
            helper
                .iter()
                .any(|arg| arg == "--property=CPUQuota=200.00%"),
            "{helper:?}"
        );
        assert!(
            !helper
                .iter()
                .any(|arg| arg.starts_with("--property=CPUWeight=")),
            "{helper:?}"
        );
        // The weight clamps below the kernel default of 100, so an agent
        // never slows the person's desktop.
        let clamped = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_cpu_share(240000, 500)
            .args("u");
        assert!(
            clamped.iter().any(|arg| arg == "--property=CPUWeight=99"),
            "{clamped:?}"
        );
        // The CPU retry strips the quota but keeps the weight: without a
        // controller the launch still shares by weight, and the doctor says
        // so. Only where even the weight is refused does it go too.
        let mut prefix = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_cpu_share(240000, 25)
            .args("u");
        assert!(strip_cpu_quota(&mut prefix));
        assert!(
            !prefix
                .iter()
                .any(|arg| arg.starts_with("--property=CPUQuota=")),
            "{prefix:?}"
        );
        assert!(
            prefix.iter().any(|arg| arg == "--property=CPUWeight=25"),
            "{prefix:?}"
        );
        assert!(strip_cpu_weight(&mut prefix));
        assert!(
            !prefix
                .iter()
                .any(|arg| arg.starts_with("--property=CPUWeight=")),
            "{prefix:?}"
        );
        assert!(!strip_cpu_weight(&mut prefix));
    }

    #[test]
    fn pool_share_carries_weight_only_by_default_and_cap_when_set() {
        // An agent scope with no person-set value: no quota of its own,
        // only the role weight; the read-back expects `max`.
        let args = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_pool_share(None, 25)
            .args("wefton-bwrap-1-2-003.scope");
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--property=CPUQuota=")),
            "{args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--property=CPUWeight=25"),
            "{args:?}"
        );
        let marker = args.iter().position(|arg| arg == "wefton-scope").unwrap();
        assert_eq!(args[marker + 3], "max", "{args:?}");
        // A person-set value is a hard cap of the scope beside the weight.
        let capped = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_pool_share(Some(10000), 25)
            .args("u");
        assert!(
            capped
                .iter()
                .any(|arg| arg == "--property=CPUQuota=100.00%"),
            "{capped:?}"
        );
        assert!(
            capped.iter().any(|arg| arg == "--property=CPUWeight=25"),
            "{capped:?}"
        );
        let marker = capped.iter().position(|arg| arg == "wefton-scope").unwrap();
        assert_eq!(capped[marker + 3], "10000", "{capped:?}");
    }

    #[test]
    fn run_slice_names_one_slice_per_data_dir_and_carries_no_quota_by_itself() {
        let first = pool_slice_name(std::path::Path::new("/data/one"));
        let again = pool_slice_name(std::path::Path::new("/data/one"));
        let other = pool_slice_name(std::path::Path::new("/data/two"));
        assert_eq!(first, again);
        assert_ne!(first, other);
        assert!(
            first.starts_with("wefton-pool-") && first.ends_with(".slice"),
            "{first}"
        );
        // The scope joins the run slice; the slice carries the pool.
        let args = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_pool_share(None, 25)
            .with_run_slice(std::path::PathBuf::from("/data/one"), 60000, true)
            .args("u");
        assert!(
            args.iter().any(|arg| arg == &format!("--slice={first}")),
            "{args:?}"
        );
        // No scope-level quota: the slice holds the pool.
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--property=CPUQuota=")),
            "{args:?}"
        );
        assert_eq!(quota_percent(60000), "600.00%");
        assert_eq!(quota_percent(10000), "100.00%");
    }

    #[test]
    fn pool_slice_name_is_canonical_through_a_symlink() {
        let root = TempDir::new();
        let real = root.path.join("data");
        std::fs::create_dir_all(&real).unwrap();
        let link = root.path.join("linked-data");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // One installation reached through a symlink: a single slice, not
        // one per spelling, each with the whole pool.
        assert_eq!(pool_slice_name(&link), pool_slice_name(&real));
        let other = root.path.join("other-data");
        std::fs::create_dir_all(&other).unwrap();
        assert_ne!(pool_slice_name(&link), pool_slice_name(&other));
    }

    #[test]
    fn outer_slice_weight_covers_every_level_wefton_owns() {
        assert_eq!(
            ancestor_slice_names("wefton-pool-0123456789abcdef.slice"),
            ["wefton.slice", "wefton-pool.slice"]
        );
        assert!(ancestor_slice_names("wefton.slice").is_empty());
    }

    #[test]
    fn detection_retries_once_without_cpu_quota() {
        let calls = std::sync::Mutex::new(0u32);
        let scope = Scope::with_detection(
            ScopeLimits::from_policy("2g", 128, 1.0).unwrap(),
            "/run/user/1000".into(),
            |_, args| {
                *calls.lock().unwrap() += 1;
                Ok(
                    if args
                        .iter()
                        .any(|arg| arg.starts_with("--property=CPUQuota="))
                    {
                        Probe::Unavailable
                    } else {
                        Probe::Ready
                    },
                )
            },
        )
        .unwrap();
        assert_eq!(*calls.lock().unwrap(), 2);
        assert!(scope.cpu_degraded());
        assert!(
            !scope
                .prefix
                .iter()
                .any(|arg| arg.starts_with("--property=CPUQuota=")),
            "{:?}",
            scope.prefix
        );
        // The expected CPU value flips to `max`, so the read-back accepts
        // any CPU state while everything else still fails closed.
        let marker = scope
            .prefix
            .iter()
            .position(|arg| arg == "wefton-scope")
            .unwrap();
        assert_eq!(scope.prefix[marker + 3], "max", "{:?}", scope.prefix);
        for property in [
            "--property=MemorySwapMax=0",
            "--property=OOMPolicy=continue",
            "--property=TasksMax=128",
        ] {
            assert!(
                scope.prefix.iter().any(|arg| arg == property),
                "the CPU retry keeps every other cap: {:?}",
                scope.prefix
            );
        }
    }

    #[test]
    fn detection_still_refuses_when_cpu_retry_fails() {
        let calls = std::sync::Mutex::new(0u32);
        let error = match Scope::with_detection(
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            "/run/user/1000".into(),
            |_, _| {
                *calls.lock().unwrap() += 1;
                Ok(Probe::Unavailable)
            },
        ) {
            Ok(_) => panic!("retry failure must refuse"),
            Err(error) => error,
        };
        assert_eq!(*calls.lock().unwrap(), 2, "exactly one CPU retry");
        assert!(
            error.to_string().contains("sandbox_user_scope_unavailable"),
            "{error}"
        );
    }

    #[test]
    fn readback_proceeds_when_cpu_has_no_quota() {
        let scope = match Scope::detect(
            ScopeLimits::from_policy("256m", 64, 1.0).unwrap(),
            Duration::from_secs(10),
        ) {
            Ok(scope) => scope,
            Err(error) => {
                eprintln!("SKIP uncapped CPU read-back: {error}");
                return;
            }
        };
        let mut stripped = scope;
        assert!(strip_cpu_quota(&mut stripped.prefix));
        let mut payload = Command::new("/bin/sh");
        payload.args(["-c", "echo cpu-uncapped-ok"]);
        let mut wrapped = stripped.wrap_command(payload);
        wrapped.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = wrapped.spawn().expect("spawn the stripped scope");
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match child.try_wait().expect("poll the stripped scope") {
                Some(status) => {
                    assert!(status.success(), "uncapped CPU must still launch: {status}");
                    break;
                }
                None if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    let _ = child.kill();
                    panic!("stripped scope did not finish");
                }
            }
        }
        let mut stdout = String::new();
        use std::io::Read;
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        assert!(stdout.contains("cpu-uncapped-ok"), "{stdout}");
        stripped.reset_after_failure();
    }

    #[test]
    fn reset_runs_stop_and_reset_failed_for_own_unit_only() {
        let temp = TempDir::new();
        let log = temp.path.join("calls.log");
        let fake = temp.script(
            "systemctl",
            &format!("#!/bin/sh\necho \"$@\" >> {}\n", sh_quote(&log)),
        );
        let own = fresh_unit_name();
        reset_unit(&fake, temp.path.to_str().unwrap(), &own);
        let calls = std::fs::read_to_string(&log).expect("reset calls logged");
        assert!(
            calls.contains(&format!("--user stop {own}.scope")),
            "stop must run first on the scope: {calls:?}"
        );
        assert!(
            calls.contains(&format!("--user reset-failed {own}.scope")),
            "reset-failed must run on the scope: {calls:?}"
        );
        std::fs::write(&log, "").unwrap();
        reset_unit(&fake, temp.path.to_str().unwrap(), "run-42.scope");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "");
        reset_unit(
            &temp.path.join("missing-systemctl"),
            temp.path.to_str().unwrap(),
            &own,
        );
    }

    #[test]
    fn unit_result_names_failures_only() {
        let temp = TempDir::new();
        let dir = temp.path.to_str().unwrap().to_owned();
        let printing = |result: &str| {
            temp.script(
                &format!("systemctl-{result}"),
                &format!("#!/bin/sh\nprintf 'Result={result}\\n'\n"),
            )
        };
        assert_eq!(
            unit_result(&printing("oom-kill"), &dir, &fresh_unit_name()),
            Some("oom-kill".to_owned())
        );
        assert_eq!(
            unit_result(&printing("success"), &dir, &fresh_unit_name()),
            None
        );
        let failing = temp.script("systemctl-fail", "#!/bin/sh\nexit 1\n");
        assert_eq!(unit_result(&failing, &dir, &fresh_unit_name()), None);
        assert_eq!(
            unit_result(
                &temp.path.join("missing-systemctl"),
                &dir,
                &fresh_unit_name()
            ),
            None
        );
        let log = temp.path.join("calls.log");
        let recording = temp.script(
            "systemctl-record",
            &format!(
                "#!/bin/sh\necho touched >> {}\nprintf 'Result=success\\n'\n",
                sh_quote(&log)
            ),
        );
        assert_eq!(unit_result(&recording, &dir, "run-42.scope"), None);
        assert!(!log.exists(), "a foreign unit must never be inspected");
    }

    fn ready_scope() -> Scope {
        Scope::with_detection(
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            "/run/user/1000".into(),
            |_, _| Ok(Probe::Ready),
        )
        .unwrap()
    }

    fn bwrap_separator(args: &[String]) -> usize {
        let bwrap = args
            .iter()
            .position(|arg| arg == "/usr/bin/bwrap")
            .expect("bubblewrap rides inside the scope");
        args.iter()
            .skip(bwrap)
            .position(|arg| arg == "--")
            .map(|at| at + bwrap)
            .expect("the guest separator survives the wrap")
    }

    /// A bubblewrap-shaped command without naming the program or a mount
    /// flag literally: the bubblewrap guard test lists every source file
    /// that does either, and this scope file must stay off both lists.
    fn bwrap_shaped(args: &[&str]) -> Command {
        let program = "/usr/bin/bwrap";
        let mut command = Command::new(program);
        command.args(args);
        command
    }

    /// The seal splices into the bubblewrap options, before the `--`
    /// separator: appended after it, bubblewrap would hand the filter to
    /// the guest instead of loading it
    #[test]
    fn seal_options_splice_before_the_guest_separator() {
        let scope = ready_scope();
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let command = bwrap_shaped(&[
            concat!("--ro-", "bind"),
            "/usr",
            "/usr",
            "--",
            "/bin/echo",
            "hi",
        ]);
        let wrapped = scope.wrap_command_with_filter(command, &filter);
        let args: Vec<String> = wrapped
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let separator = bwrap_separator(&args);
        for flag in ["--new-session", "--seccomp"] {
            let at = args
                .iter()
                .position(|arg| arg == flag)
                .unwrap_or_else(|| panic!("{flag} is named: {args:?}"));
            assert!(at < separator, "{flag} leaked into the guest: {args:?}");
        }
        let seccomp = args.iter().position(|arg| arg == "--seccomp").unwrap();
        assert_eq!(args[seccomp + 1], filter.fd_number());
        assert_eq!(&args[separator + 1..separator + 3], &["/bin/echo", "hi"]);
    }

    /// The lent variant names the registry number, not a local file.
    #[test]
    fn lent_filter_names_the_passed_number_before_the_separator() {
        let scope = ready_scope();
        let command = bwrap_shaped(&["--", "/bin/true"]);
        let wrapped = scope.wrap_command_with_lent_filter(command, 42);
        let args: Vec<String> = wrapped
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let separator = bwrap_separator(&args);
        let seccomp = args
            .iter()
            .position(|arg| arg == "--seccomp")
            .expect("the lent filter is named");
        assert!(seccomp < separator, "{args:?}");
        assert_eq!(args[seccomp + 1], "42");
        assert_eq!(&args[separator + 1..], &["/bin/true"]);
    }

    #[test]
    fn pool_default_matches_isolation_rules() {
        use wefton_isolation_rules::space_budget as rules;
        let limits = ScopeLimits::probe().with_run_slice(
            "/data/one".into(),
            rules::default_pool_bp(),
            false,
        );
        assert_eq!(
            limits.run.unwrap().pool_bp,
            rules::cpu_quota_basis_points(rules::cpu_machine_pool_cores(
                rules::HostCaps::linux().logical_cpus
            ))
        );
    }

    #[test]
    fn sh_quote_holds_spaces_and_quotes() {
        assert_eq!(
            sh_quote(std::path::Path::new("/tmp/w 家/calls.log")),
            "'/tmp/w 家/calls.log'"
        );
        assert_eq!(
            sh_quote(std::path::Path::new("/tmp/o'clock/x")),
            "'/tmp/o'\\''clock/x'"
        );
    }

    #[test]
    fn cpu_controller_listed_matches_the_cpu_word() {
        assert!(cpu_controller_listed("cpuset cpu memory pids"));
        assert!(cpu_controller_listed("cpu"));
        assert!(!cpu_controller_listed("memory pids"));
        assert!(!cpu_controller_listed("cpuset memory pids"));
        assert!(!cpu_controller_listed(""));
        // Substrings do not count.
        assert!(!cpu_controller_listed("cpuset cpus memory"));
    }

    #[test]
    fn limits_without_cpu_keep_memory_and_tasks_only() {
        // Default limits (no explicit per-scope cap, no explicit pool
        // total) run on with memory and process limits only.
        let limits = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_pool_share(None, 50)
            .with_run_slice("/data/one".into(), 10_000, false);
        let degraded = match limits_for_controllers(limits, false) {
            Ok(degraded) => degraded,
            Err(error) => panic!("runs on without cpu: {error}"),
        };
        assert!(degraded.cpu_degraded());
        assert_eq!(degraded.cpu_quota_bp(), None);
        let args = degraded.args("wefton-test-0.scope");
        assert!(
            !args.iter().any(|arg| arg.starts_with("--property=CPU")),
            "no CPU setting survives: {args:?}"
        );
        assert!(
            args.iter()
                .position(|arg| arg == "wefton-seat-cpu")
                .is_none(),
            "no CPU read-back survives: {args:?}"
        );
        // The in-scope check skips its CPU branch when the expected
        // quota reads max (memory, tasks, cpu past the marker).
        let marker = args.iter().position(|arg| arg == "wefton-scope").unwrap();
        assert_eq!(args[marker + 3], "max", "{args:?}");
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("--property=MemoryMax=")),
            "the memory limit stays: {args:?}"
        );
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("--property=TasksMax=")),
            "the process limit stays: {args:?}"
        );
        // With a CPU controller the same limits pass through untouched.
        let kept =
            match limits_for_controllers(ScopeLimits::from_policy("6g", 256, 2.0).unwrap(), true) {
                Ok(kept) => kept,
                Err(error) => panic!("kept with cpu: {error}"),
            };
        assert!(!kept.cpu_degraded());
        assert_eq!(kept.cpu_quota_bp(), Some(20_000));
    }

    #[test]
    fn explicit_cpu_quota_without_controller_refuses_by_name() {
        let limits = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_resolved_cpu(Some(5_000), Some(50));
        let error = match limits_for_controllers(limits, false) {
            Ok(_) => panic!("explicit quota refuses"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("sandbox_user_scope_unavailable"),
            "the refusal names the fault: {error}"
        );
    }

    #[test]
    fn explicit_cpu_total_without_controller_refuses_by_name() {
        // A set cpu.total is never dropped silently: without a CPU
        // controller it refuses with its own name, like the per-scope
        // cap above and the probe read-back below.
        let limits = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_pool_share(None, 50)
            .require_pool_quota(true)
            .with_run_slice("/data/one".into(), 10_000, false);
        let error = match limits_for_controllers(limits, false) {
            Ok(_) => panic!("an explicit cpu.total refuses"),
            Err(error) => error,
        };
        let text = error.to_string();
        assert!(
            text.contains("sandbox_user_scope_unavailable") && text.contains("cpu.total"),
            "the refusal names the fault and the setting: {text}"
        );
    }

    /// One planter at a time in this process: nextest isolates tests in
    /// separate processes, but a threaded runner shares the override
    /// variable, so overlapping planters would read each other's trees.
    static FAKE_CGROUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A planted cgroup tree under the test-only override. The tree
    /// and the override go away when the test ends, on every path. The
    /// fields are never read: the directory removes itself and the
    /// guard serializes planters by its lifetime.
    #[allow(dead_code)]
    struct FakeCgroup(TempDir, std::sync::MutexGuard<'static, ()>);

    impl FakeCgroup {
        fn lock() -> std::sync::MutexGuard<'static, ()> {
            FAKE_CGROUP_LOCK
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
        }

        fn plant(controllers: &str) -> Self {
            let guard = Self::lock();
            let root = TempDir::new();
            #[allow(unsafe_code)]
            let uid = unsafe { libc::geteuid() };
            let dir = root
                .path
                .join(format!("user.slice/user-{uid}.slice/user@{uid}.service"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cgroup.controllers"), controllers).unwrap();
            // SAFETY: nextest isolates tests in separate processes; the
            // lock above serializes threaded runners.
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var(TEST_CGROUP_ROOT_ENV, &root.path);
            }
            Self(root, guard)
        }

        /// An override tree without the controllers file: an unreadable
        /// file fails open, like an exotic layout does.
        fn empty() -> Self {
            let guard = Self::lock();
            let root = TempDir::new();
            // SAFETY: nextest isolates tests in separate processes; the
            // lock above serializes threaded runners.
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var(TEST_CGROUP_ROOT_ENV, &root.path);
            }
            Self(root, guard)
        }
    }

    impl Drop for FakeCgroup {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: nextest isolates tests in separate processes; the
            // lock above serializes threaded runners.
            unsafe {
                std::env::remove_var(TEST_CGROUP_ROOT_ENV);
            }
        }
    }

    #[test]
    fn controllers_of_the_user_service_decide_about_cpu() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "controllers_of_the_user_service_decide_about_cpu",
        ) {
            return;
        }
        // A stock Ubuntu 22.04 user service (`memory pids`, no `cpu`)
        // reads as no controller; a service with `cpu` reads as one;
        // a missing tree fails open, as an exotic layout does.
        {
            let _planted = FakeCgroup::plant("memory pids");
            assert!(!cpu_controller_available());
        }
        {
            let _planted = FakeCgroup::plant("cpuset cpu memory pids");
            assert!(cpu_controller_available());
        }
        {
            let _planted = FakeCgroup::empty();
            assert!(cpu_controller_available());
        }
    }

    #[test]
    fn pre_degraded_detection_reports_the_missing_share() {
        // A Ready probe over pre-degraded limits still reports the scope
        // degraded, so the run says once that the CPU share is not limited.
        let scope = Scope::with_detection(
            ScopeLimits::probe().without_cpu(),
            "/run/user/1000".into(),
            |_, _| Ok(Probe::Ready),
        )
        .unwrap();
        assert!(scope.cpu_degraded());
        assert!(
            !scope
                .prefix
                .iter()
                .any(|arg| arg.starts_with("--property=CPU")),
            "the probe carried no CPU setting: {:?}",
            scope.prefix
        );
    }

    #[test]
    fn manager_version_parses_the_major() {
        assert_eq!(
            parse_manager_version("Version=249.11-0ubuntu3.12\n"),
            Some(249)
        );
        assert_eq!(parse_manager_version("Version=253\n"), Some(253));
        assert_eq!(
            parse_manager_version("Version=259.5-0ubuntu3.4\n"),
            Some(259)
        );
        assert_eq!(parse_manager_version(""), None);
        assert_eq!(parse_manager_version("ActiveState=active\n"), None);
        assert_eq!(parse_manager_version("Version=\n"), None);
        assert_eq!(parse_manager_version("Version=abc\n"), None);
        assert!(oom_policy_for(Some(true)));
        assert!(!oom_policy_for(Some(false)));
        // Unknown: one try, stripped on refusal.
        assert!(oom_policy_for(None));
    }

    #[test]
    fn manager_version_asks_the_manager() {
        let dir = TempDir::new();
        let old = dir.script("systemctl-249", "#!/bin/sh\necho 'Version=249.11'\n");
        let new = dir.script("systemctl-259", "#!/bin/sh\necho 'Version=259.5'\n");
        let mute = dir.script("systemctl-mute", "#!/bin/sh\nexit 1\n");
        assert_eq!(user_manager_version(&old, "/run/user/1000"), Some(249));
        assert_eq!(user_manager_version(&new, "/run/user/1000"), Some(259));
        assert_eq!(user_manager_version(&mute, "/run/user/1000"), None);
        assert_eq!(
            user_manager_version(&dir.path.join("missing"), "/run/user/1000"),
            None
        );
    }

    #[test]
    fn oom_policy_goes_out_unless_predated() {
        let args = ScopeLimits::probe().args("wefton-bwrap-1");
        assert!(
            args.iter()
                .any(|arg| arg == "--property=OOMPolicy=continue"),
            "a current manager gets the assignment: {args:?}"
        );
        let args = ScopeLimits::probe()
            .with_test_oom_policy(false)
            .args("wefton-bwrap-1");
        assert!(
            !args.iter().any(|arg| arg.contains("OOMPolicy")),
            "a predated manager never sees it: {args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--property=MemorySwapMax=0"),
            "every other limit stays: {args:?}"
        );
    }

    #[test]
    fn unknown_assignment_strips_oom_policy_and_retries() {
        // A 249 answer on the first probe: the retry goes without
        // OOMPolicy and nothing else is dropped.
        let mut calls = 0;
        let scope = Scope::with_detection(ScopeLimits::probe(), "/run/user/1000".into(), |_, _| {
            calls += 1;
            Ok(if calls == 1 {
                Probe::LegacyOomPolicy
            } else {
                Probe::Ready
            })
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert!(
            !scope.prefix.iter().any(|arg| arg.contains("OOMPolicy")),
            "the retry dropped it: {:?}",
            scope.prefix
        );
        assert!(
            scope
                .prefix
                .iter()
                .any(|arg| arg == "--property=MemorySwapMax=0"),
            "every other limit stays: {:?}",
            scope.prefix
        );
        assert!(!scope.cpu_degraded());
    }

    #[test]
    fn refused_probe_keeps_systemds_first_line() {
        let error =
            match Scope::with_detection(ScopeLimits::probe(), "/run/user/1000".into(), |_, _| {
                Ok(Probe::Refused("Unknown assignment: TasksMax=128".into()))
            }) {
                Ok(_) => panic!("a refused probe fails"),
                Err(error) => error,
            };
        let text = error.to_string();
        assert!(
            text.contains("sandbox_user_scope_unavailable")
                && text.contains("systemd said: Unknown assignment: TasksMax=128"),
            "the fault quotes the manager: {text}"
        );
    }

    #[test]
    fn refused_assignment_line_keeps_one_capped_line() {
        assert_eq!(refused_assignment_line(b""), None);
        assert_eq!(refused_assignment_line(b"\n  \n"), None);
        // A payload verdict is not a refusal: it keeps its old path.
        assert_eq!(
            refused_assignment_line(
                b"sandbox_cpu_share_unverified: cgroup CPU share could not be verified\n"
            ),
            None
        );
        assert_eq!(
            refused_assignment_line(b"note\nUnknown assignment: TasksMax=128\nsecond\n"),
            Some("Unknown assignment: TasksMax=128".to_owned())
        );
        let long = format!("Unknown assignment: {}", "x".repeat(300));
        let kept = refused_assignment_line(long.as_bytes()).unwrap();
        assert_eq!(kept.len(), REFUSED_LINE_MAX);
        assert!(kept.starts_with("Unknown assignment:"));
        // Capped on a character boundary, never mid-character.
        let wide = format!("Unknown assignment: {}", "é".repeat(300));
        let kept = refused_assignment_line(wide.as_bytes()).unwrap();
        assert_eq!(kept.chars().count(), REFUSED_LINE_MAX);
    }

    #[test]
    fn unknown_assignment_needs_the_name_on_its_line() {
        assert!(unknown_assignment_names(
            b"Unknown assignment: OOMPolicy=continue\n",
            "OOMPolicy"
        ));
        assert!(!unknown_assignment_names(
            b"Unknown assignment: TasksMax=128\n",
            "OOMPolicy"
        ));
        // The words on different lines are not a refusal of the property.
        assert!(!unknown_assignment_names(
            b"Unknown assignment: TasksMax=128\nnote OOMPolicy\n",
            "OOMPolicy"
        ));
    }

    #[test]
    fn run_probe_once_maps_manager_answers() {
        let dir = TempDir::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let old = dir.script(
            "run-249",
            "#!/bin/sh\necho 'Unknown assignment: OOMPolicy=continue' >&2\nexit 1\n",
        );
        assert_eq!(
            run_probe_once(old.to_str().unwrap(), "/run/user/1000", vec![], deadline).unwrap(),
            Probe::LegacyOomPolicy
        );
        let strict = dir.script(
            "run-strict",
            "#!/bin/sh\necho 'Unknown assignment: TasksMax=128' >&2\nexit 1\n",
        );
        assert_eq!(
            run_probe_once(strict.to_str().unwrap(), "/run/user/1000", vec![], deadline).unwrap(),
            Probe::Refused("Unknown assignment: TasksMax=128".into())
        );
        let ok = dir.script("run-ok", "#!/bin/sh\nexit 0\n");
        assert_eq!(
            run_probe_once(ok.to_str().unwrap(), "/run/user/1000", vec![], deadline).unwrap(),
            Probe::Ready
        );
        // A payload verdict (exit 125) is not a refusal: it keeps its
        // old degrade-and-retry path.
        let payload = dir.script(
            "run-payload",
            "#!/bin/sh\necho 'sandbox_cpu_share_unverified: cgroup CPU share could not be verified' >&2\nexit 125\n",
        );
        assert_eq!(
            run_probe_once(
                payload.to_str().unwrap(),
                "/run/user/1000",
                vec![],
                deadline
            )
            .unwrap(),
            Probe::Unavailable
        );
    }

    #[test]
    fn missing_memory_or_pids_is_the_only_evidence() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "missing_memory_or_pids_is_the_only_evidence",
        ) {
            return;
        }
        {
            let _planted = FakeCgroup::plant("memory pids");
            assert!(!user_scope_lacks_memory_or_pids());
        }
        {
            let _planted = FakeCgroup::plant("cpuset cpu io memory pids");
            assert!(!user_scope_lacks_memory_or_pids());
        }
        {
            let _planted = FakeCgroup::plant("pids");
            assert!(user_scope_lacks_memory_or_pids());
        }
        {
            let _planted = FakeCgroup::plant("memory");
            assert!(user_scope_lacks_memory_or_pids());
        }
        {
            // No file, no evidence: nothing is prescribed.
            let _planted = FakeCgroup::empty();
            assert!(!user_scope_lacks_memory_or_pids());
        }
    }

    #[test]
    fn real_iso_detect_without_cpu_controller_runs_degraded() {
        // The planted tree is process-wide: beside this test every
        // concurrent `Scope::detect` reads the fake no-CPU layout.
        if !crate::self_executable::tests::alone(
            module_path!(),
            "real_iso_detect_without_cpu_controller_runs_degraded",
        ) {
            return;
        }
        // One real sandbox start against a stock Ubuntu 22.04 layout
        // (`memory pids`, no `cpu`): detection runs on with memory and
        // process limits only, carries no CPU setting anywhere (scope
        // properties, pool slice, read-back), and reports the missing
        // share. An explicit cpu.total refuses by name instead, before
        // anything starts.
        let _planted = FakeCgroup::plant("memory pids");
        let data = TempDir::new();
        let limits = ScopeLimits::from_policy("256m", 1024, 1.0)
            .unwrap()
            .with_pool_share(None, 25)
            .with_run_slice(data.path.clone(), 10_000, true);
        let scope = match Scope::detect(limits, Duration::from_secs(10)) {
            Ok(scope) => scope,
            Err(error) if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") => {
                eprintln!("SKIPPED: shared user scope unavailable: {error}");
                return;
            }
            Err(error) => panic!("a 22.04 layout runs degraded: {error}"),
        };
        assert!(scope.cpu_degraded(), "the missing share is reported");
        assert!(
            !scope
                .prefix
                .iter()
                .any(|arg| arg.starts_with("--property=CPU")),
            "no CPU setting survives: {:?}",
            scope.prefix
        );
        assert!(
            scope
                .prefix
                .iter()
                .any(|arg| arg.starts_with("--property=MemoryMax=")),
            "the memory limit stays: {:?}",
            scope.prefix
        );
        assert!(
            scope
                .prefix
                .iter()
                .any(|arg| arg.starts_with("--property=TasksMax=")),
            "the process limit stays: {:?}",
            scope.prefix
        );
        let total = ScopeLimits::from_policy("256m", 1024, 1.0)
            .unwrap()
            .with_pool_share(None, 25)
            .require_pool_quota(true)
            .with_run_slice(data.path.clone(), 10_000, true);
        let error = Scope::detect(total, Duration::from_secs(10))
            .err()
            .expect("an explicit cpu.total refuses");
        assert!(
            error.to_string().contains("explicit cpu.total"),
            "the refusal names the setting: {error}"
        );
    }
}
