//! One pure resolver for per-space resource budgets.
//!
//! Launch code on every system calls [`resolve`] with the same inputs, and the
//! inventory command calls it too, so configured values are identical wherever
//! they are shown. Precedence per resource: an explicitly stored project limit
//! wins, then the sandbox file, then the role default. A Windows ceiling that
//! lowers a value is reported through `source = host_ceiling_clamp` together
//! with the pre-clamp value, so the clamp is never hidden.

use crate::iso_policy::{
    SandboxPolicy, default_task_limit, host_logical_cpus, role_table, shares_seat_resources,
};
use wefton_foundation::core_error::JsonValue;

/// Launch-to-ready bound on both systems, in milliseconds.
pub const LAUNCH_TIMEOUT_MS: u64 = 30_000;
/// Longest a launch cleanup may take after the bound above fires.
pub const LAUNCH_CLEANUP_MS: u64 = 5_000;
/// Windows job ceiling for the process count.
pub const WINDOWS_PROCESS_CEILING: u64 = 32;
/// Windows job ceiling for CPU rate, in basis points of the machine.
pub const WINDOWS_CPU_CEILING_BP: u64 = 1250;

/// Host facts the resolver needs. `windows` selects the process-count unit and
/// the Windows job ceilings; Linux launches pass `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostCaps {
    pub logical_cpus: u32,
    pub windows: bool,
}

impl HostCaps {
    pub fn linux() -> Self {
        Self {
            logical_cpus: host_logical_cpus(),
            windows: false,
        }
    }
}

/// One resolved resource: the enforced amount, the human text, the unit, where
/// the value came from, and the pre-clamp value when a ceiling lowered it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedResource {
    pub value: String,
    pub amount: u64,
    pub unit: &'static str,
    pub source: &'static str,
    pub clamped_from: Option<String>,
}

/// The full budget for one space: memory and disk in bytes, CPU in cores with
/// both the Linux quota and the Windows machine rate, processes as tasks on
/// Linux and processes on Windows, the entry cap, plus the two deadlines.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceBudget {
    pub memory: ResolvedResource,
    pub cpu_cores: f64,
    pub cpu_source: &'static str,
    /// Linux `CPUQuota` in basis points of one core: the aggregate pool all
    /// agents share, carried by the run slice. `cpu.total` sets it, else the
    /// computed pool.
    pub cpu_quota_bp: u64,
    pub cpu_shared: bool,
    pub cpu_pool_required: bool,
    /// The hard per-scope `CPUQuota` in basis points: `Some` exactly when a
    /// person set this role's value (`cpu.worker`, `cpu.reviewer`,
    /// `cpu.check`, or the sandbox file), so that key does what it says.
    /// `None` (a computed default) leaves the scope uncapped: weight only
    /// under the slice pool.
    pub cpu_scope_cap_bp: Option<u64>,
    /// Windows job CPU rate in basis points of the machine, clamped. Jobs
    /// cannot share by weight, so Windows keeps the hard per-agent rate.
    pub cpu_machine_bp: u64,
    pub cpu_clamped_from: Option<u64>,
    /// The seat's cgroup weight. The default is equal across roles. A CPU
    /// or concurrency setting selects its proportional share of the pool.
    pub cpu_weight: u32,
    /// The machine-following CPU pool in cores that all agents share.
    pub cpu_pool_cores: f64,
    pub processes: ResolvedResource,
    pub disk: ResolvedResource,
    pub entries: ResolvedResource,
    /// Writable scratch for the cargo home (and a check's room to write).
    /// Backed by RAM, so it never passes the memory budget; a value above
    /// is clamped with the clamp shown, like the Windows ceilings.
    pub cargo_home: ResolvedResource,
    pub launch_timeout_ms: u64,
    pub turn_deadline_ms: u64,
    pub turn_deadline_source: &'static str,
}

/// Windows job CPU rate: cores as basis points of all logical processors.
/// `logical_cpus` is the launch-time count; 0 is treated as 1.
pub fn cpu_machine_basis_points(cores: f64, logical_cpus: u32) -> u64 {
    let logical = logical_cpus.max(1) as f64;
    (cores / logical * 10_000.0).round().max(0.0) as u64
}

pub use wefton_contracts::platform_policy_records::{
    SEAT_CPU_WEIGHT, cpu_default_cores, cpu_machine_pool_cores, cpu_quota_basis_points,
    default_pool_bp,
};

/// What a Linux launch really sets as the scope's hard `CPUQuota`: the
/// person's cap when one is set, else the role's own quota for an
/// unshared role (its scope keeps the quota `from_policy` computed),
/// else nothing (a shared scope joins the pool by weight). Mirrors
/// `ScopeLimits::with_resolved_cpu`, which the adapter owns and this
/// layer must not depend on; a cross-layer test pins the two equal.
pub fn expected_scope_quota_bp(budget: &SpaceBudget) -> Option<u64> {
    budget.cpu_scope_cap_bp.or(if budget.cpu_shared {
        None
    } else {
        Some(cpu_quota_basis_points(budget.cpu_cores))
    })
}

/// Default entry cap per space when nothing is stored. Mirrors the policy
/// defaults for both roles.
pub const ENTRIES_DEFAULT: u64 = 2_000_000;

pub use wefton_contracts::platform_policy_records::cpu_max_concurrent_of as max_concurrent_of;

/// The cgroup weight share for one agent: its cores as a share of the pool,
/// scaled to below the kernel default of 100.
pub fn cpu_weight_share(agent_cores: f64, pool_cores: f64) -> u32 {
    let usable = |cores: f64| !cores.is_nan() && cores > 0.0;
    if !usable(pool_cores) || !usable(agent_cores) {
        return 1;
    }
    (agent_cores / pool_cores * 100.0).round().clamp(1.0, 99.0) as u32
}

fn parse_size(raw: &str) -> Option<u64> {
    let (digits, unit) = match raw.as_bytes().last() {
        Some(b'b' | b'B') => (&raw[..raw.len() - 1], 1u64),
        Some(b'k' | b'K') => (&raw[..raw.len() - 1], 1024u64),
        Some(b'm' | b'M') => (&raw[..raw.len() - 1], 1024u64.pow(2)),
        Some(b'g' | b'G') => (&raw[..raw.len() - 1], 1024u64.pow(3)),
        _ => (raw, 1u64),
    };
    if digits.is_empty() || digits.len() > 5 || digits.starts_with('0') {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

fn size_text(bytes: u64) -> String {
    for (unit, suffix) in [(1024u64.pow(3), "g"), (1024u64.pow(2), "m"), (1024, "k")] {
        if bytes >= unit && bytes.is_multiple_of(unit) {
            return format!("{}{suffix}", bytes / unit);
        }
    }
    format!("{bytes}")
}

/// Cargo-home scratch from the role's memory budget and the project's
/// explicit ask: the ask, else half of memory up to 2g, never past memory
/// (the scratch is RAM-backed). `None` when the ask is not a size.
/// `project limits spaces` and the seat launcher both read this function,
/// so the reported value is the enforced one.
pub fn cargo_scratch_bytes(memory_bytes: u64, asked: Option<&str>) -> Option<u64> {
    let default = (memory_bytes / 2).min(2 * 1024 * 1024 * 1024);
    let want = match asked {
        Some(text) => parse_size(text)?,
        None => default,
    };
    Some(want.min(memory_bytes))
}

fn role_key(role: &str) -> Option<&'static str> {
    match role {
        "worker" | "engineer" | "researcher" => Some("worker"),
        "reviewer" | "dispatcher" => Some("reviewer"),
        _ => None,
    }
}

fn stored_section<'a>(limits: &'a JsonValue, section: &str, key: &str) -> Option<&'a str> {
    match limits {
        JsonValue::Object(map) => match map.get(section) {
            Some(JsonValue::Object(section)) => match section.get(key) {
                Some(JsonValue::String(text)) => Some(text),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn stored_value<'a>(limits: &'a JsonValue, section: &str, key: &str) -> Option<&'a JsonValue> {
    match limits {
        JsonValue::Object(map) => match map.get(section) {
            Some(JsonValue::Object(section)) => section.get(key),
            _ => None,
        },
        _ => None,
    }
}

/// A stored numeric value: a number, or a string holding one. `set` stores
/// what the user typed; both shapes resolve. Mirrors the policy readers.
fn stored_number(limits: &JsonValue, section: &str, key: &str) -> Option<f64> {
    use wefton_foundation::core_error::JsonNumber;
    match stored_value(limits, section, key)? {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Float(n)) => Some(*n),
        JsonValue::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn stored_count(limits: &JsonValue, section: &str, key: &str) -> Option<u64> {
    use wefton_foundation::core_error::JsonNumber;
    match stored_value(limits, section, key)? {
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Float(n)) => {
            (n.is_finite() && *n == n.round() && *n >= 0.0).then_some(*n as u64)
        }
        JsonValue::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn override_role(role: &str) -> &str {
    match role {
        "engineer" | "researcher" => "worker",
        "dispatcher" => "reviewer",
        _ => role,
    }
}

/// Launch facts that change which defaults apply. `review_builds`: the
/// review may build (the project configures checks), so a reviewer resolves
/// the worker's memory default instead of the small review one. `is_check`:
/// a check launch, which reads the `check` CPU key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResolveOpts {
    pub review_builds: bool,
    pub is_check: bool,
}

/// Resolve the budget for one space. `stored_limits` is the stored
/// `policy.limits` object (defaults NOT merged in), so an explicitly stored
/// value wins over the sandbox file while an unset value leaves the sandbox
/// file in force.
pub fn resolve(
    stored_limits: &JsonValue,
    sandbox: Option<&SandboxPolicy>,
    role: &str,
    host: &HostCaps,
) -> Result<SpaceBudget, wefton_foundation::core_error::WeftonError> {
    resolve_with(stored_limits, sandbox, role, host, &ResolveOpts::default())
}

/// Leader and batch checks keep their helper defaults and read the check CPU key.
pub fn resolve_leader_check(
    stored_limits: &JsonValue,
    sandbox: Option<&SandboxPolicy>,
    host: &HostCaps,
) -> Result<SpaceBudget, wefton_foundation::core_error::WeftonError> {
    resolve_budget(
        stored_limits,
        sandbox,
        "worker",
        host,
        &ResolveOpts {
            review_builds: false,
            is_check: true,
        },
        true,
    )
}

/// [`resolve`] with launch facts. Turn launches pass whether the review may
/// build; check launches pass `is_check`.
pub fn resolve_with(
    stored_limits: &JsonValue,
    sandbox: Option<&SandboxPolicy>,
    role: &str,
    host: &HostCaps,
    opts: &ResolveOpts,
) -> Result<SpaceBudget, wefton_foundation::core_error::WeftonError> {
    resolve_budget(stored_limits, sandbox, role, host, opts, false)
}

fn resolve_budget(
    stored_limits: &JsonValue,
    sandbox: Option<&SandboxPolicy>,
    role: &str,
    host: &HostCaps,
    opts: &ResolveOpts,
    leader_check: bool,
) -> Result<SpaceBudget, wefton_foundation::core_error::WeftonError> {
    let base = role_table(role)?;
    let shared = !host.windows && !leader_check && shares_seat_resources(role);
    let key = role_key(role).ok_or_else(|| {
        crate::iso_policy::fail(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "role must be worker or reviewer",
            vec![("role", JsonValue::String(role.to_string()))],
        )
    })?;
    let over = sandbox.and_then(|p| p.roles.get(override_role(role)));

    // Memory: explicit project value, else sandbox file, else the project
    // default for the role (6g worker, 2g reviewer; a reviewer whose review
    // may build resolves the worker's default, since a build at 2g dies).
    // The role table's own memory column is superseded here and stays only
    // for sandbox-less callers of role_limits.
    let (memory_text, memory_source) =
        if let Some(text) = stored_section(stored_limits, "memory", key) {
            (text.to_string(), "project_limits")
        } else if let Some(text) = over
            .and_then(|o| o.memory.clone())
            .or_else(|| sandbox.and_then(|p| p.memory.clone()))
        {
            (text, "sandbox_file")
        } else if key == "worker" || (key == "reviewer" && opts.review_builds) {
            (
                "6g".to_string(),
                if key == "worker" {
                    "role_default"
                } else {
                    "review_builds"
                },
            )
        } else {
            ("2g".to_string(), "role_default")
        };
    let memory_bytes = parse_size(&memory_text).ok_or_else(|| {
        crate::iso_policy::fail(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "budget memory is not a size like 6g",
            vec![("role", JsonValue::String(role.to_string()))],
        )
    })?;

    // CPU: explicit project value, else sandbox file, else the machine
    // default for the role. A check reads the `check` key first and falls
    // back to the role key. A person-set value (project limits or sandbox
    // file) is a hard per-scope cap beside the weight; a computed default
    // carries weight only, and the slice holds the pool. Windows keeps the
    // hard per-agent rate.
    let stored_cpu = if opts.is_check {
        stored_number(stored_limits, "cpu", "check")
            .or_else(|| stored_number(stored_limits, "cpu", key))
    } else {
        stored_number(stored_limits, "cpu", key)
    };
    let default_key = if opts.is_check { "check" } else { key };
    let (cpu_cores, cpu_source_raw) = match stored_cpu {
        Some(cpus) => (cpus, "project_limits"),
        None => match over
            .and_then(|o| o.cpus)
            .or_else(|| sandbox.and_then(|p| p.cpus))
        {
            Some(cpus) => (cpus, "sandbox_file"),
            None if !shared => (base.cpus, "role_default"),
            None => (
                cpu_default_cores(
                    host.logical_cpus,
                    max_concurrent_of(stored_limits),
                    default_key,
                ),
                "machine_default",
            ),
        },
    };
    if !(0.0 < cpu_cores && cpu_cores <= 1024.0) {
        return Err(crate::iso_policy::fail(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "budget cpu is not cores like 6",
            vec![("role", JsonValue::String(role.to_string()))],
        ));
    }
    let base_pids = if leader_check || host.windows && shares_seat_resources(role) {
        256
    } else {
        default_task_limit(role, host.logical_cpus)
    };
    // The pool every agent of one run shares: the stored `cpu.total`, else
    // the computed pool. A stored value outside 1..=threads cannot hold on
    // this machine (it was set elsewhere), so the computed pool stands in.
    let threads = host.logical_cpus.max(1);
    let stored_total = stored_number(stored_limits, "cpu", "total");
    let cpu_pool_cores = stored_total
        .filter(|total| (1.0..=f64::from(threads)).contains(total))
        .unwrap_or_else(|| cpu_machine_pool_cores(threads));
    let cpu_weight = if cpu_source_raw != "machine_default"
        || stored_total.is_some()
        || stored_value(stored_limits, "runner", "maxConcurrent").is_some()
    {
        cpu_weight_share(cpu_cores, cpu_pool_cores)
    } else {
        SEAT_CPU_WEIGHT
    };
    let cpu_quota_bp = cpu_quota_basis_points(cpu_pool_cores);
    // A person-set value caps its own scope hard; a computed default leaves
    // the scope uncapped (weight only) under the slice pool.
    let cpu_scope_cap_bp = matches!(cpu_source_raw, "project_limits" | "sandbox_file")
        .then(|| cpu_quota_basis_points(cpu_cores));
    let machine_raw = cpu_machine_basis_points(cpu_cores, host.logical_cpus);
    let (cpu_machine_bp, cpu_clamped_from) = if host.windows && machine_raw > WINDOWS_CPU_CEILING_BP
    {
        (WINDOWS_CPU_CEILING_BP, Some(machine_raw))
    } else {
        (machine_raw, None)
    };
    // A ceiling that lowers the rate is reported in `source`, like processes.
    let cpu_source = if cpu_clamped_from.is_some() {
        "host_ceiling_clamp"
    } else {
        cpu_source_raw
    };

    let (processes_raw, processes_source) = if let Some(pids) = over
        .and_then(|o| o.pids_limit)
        .or_else(|| sandbox.and_then(|p| p.pids_limit))
    {
        (pids, "sandbox_file")
    } else {
        (base_pids, "role_default")
    };
    let (processes_value, processes_clamped_from, processes_source) =
        if host.windows && processes_raw > WINDOWS_PROCESS_CEILING {
            (
                WINDOWS_PROCESS_CEILING,
                Some(processes_raw.to_string()),
                "host_ceiling_clamp",
            )
        } else {
            (processes_raw, None, processes_source)
        };

    // Disk: explicit project value, else 8g per space for every role.
    let (disk_text, disk_source) = if let Some(text) = stored_section(stored_limits, "disk", key) {
        (text.to_string(), "project_limits")
    } else {
        ("8g".to_string(), "role_default")
    };
    let disk_bytes = parse_size(&disk_text).ok_or_else(|| {
        crate::iso_policy::fail(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "budget disk is not a size like 8g",
            vec![("role", JsonValue::String(role.to_string()))],
        )
    })?;

    // Entries: explicit project value, else the default cap per space.
    let (entries_value, entries_source) =
        if let Some(count) = stored_count(stored_limits, "entries", key) {
            (count, "project_limits")
        } else {
            (ENTRIES_DEFAULT, "role_default")
        };

    let (turn_deadline_ms, turn_deadline_source) = match over.and_then(|o| o.timeout_ms) {
        Some(explicit) => (explicit, "sandbox_file"),
        None => (
            crate::iso_policy::launch_timeout_default_ms(),
            "role_default",
        ),
    };

    // Cargo home: explicit project value, else half the memory budget up to
    // 2g (a worker's 6g gives 2g, a reviewer's 2g gives 1g). The scratch is
    // RAM-backed, so whatever is asked never passes the memory budget.
    let cargo_asked_text = stored_section(stored_limits, "cargo_home", key);
    let (cargo_text, cargo_source) = match cargo_asked_text {
        Some(text) => (text.to_string(), "project_limits"),
        None => (
            size_text((memory_bytes / 2).min(2 * 1024 * 1024 * 1024)),
            "role_default",
        ),
    };
    let cargo_bytes = cargo_scratch_bytes(memory_bytes, cargo_asked_text).ok_or_else(|| {
        crate::iso_policy::fail(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "budget cargo_home is not a size like 2g",
            vec![("role", JsonValue::String(role.to_string()))],
        )
    })?;
    let asked = parse_size(&cargo_text).unwrap_or(cargo_bytes);
    let (cargo_clamped_from, cargo_source) = if cargo_bytes < asked {
        (Some(cargo_text.clone()), "memory_clamp")
    } else {
        (None, cargo_source)
    };
    let cargo_value = if cargo_clamped_from.is_some() {
        size_text(cargo_bytes)
    } else {
        cargo_text
    };

    Ok(SpaceBudget {
        memory: ResolvedResource {
            value: memory_text,
            amount: memory_bytes,
            unit: "bytes",
            source: memory_source,
            clamped_from: None,
        },
        cpu_cores,
        cpu_source,
        cpu_scope_cap_bp,
        cpu_shared: shared,
        cpu_quota_bp,
        cpu_pool_required: stored_total.is_some(),
        cpu_machine_bp,
        cpu_clamped_from,
        cpu_weight,
        cpu_pool_cores,
        processes: ResolvedResource {
            value: processes_value.to_string(),
            amount: processes_value,
            unit: if host.windows { "processes" } else { "tasks" },
            source: processes_source,
            clamped_from: processes_clamped_from,
        },
        disk: ResolvedResource {
            value: disk_text,
            amount: disk_bytes,
            unit: "bytes",
            source: disk_source,
            clamped_from: None,
        },
        entries: ResolvedResource {
            value: entries_value.to_string(),
            amount: entries_value,
            unit: "entries",
            source: entries_source,
            clamped_from: None,
        },
        cargo_home: ResolvedResource {
            value: cargo_value,
            amount: cargo_bytes,
            unit: "bytes",
            source: cargo_source,
            clamped_from: cargo_clamped_from,
        },
        launch_timeout_ms: LAUNCH_TIMEOUT_MS,
        turn_deadline_ms,
        turn_deadline_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn limits(pairs: &[(&str, JsonValue)]) -> JsonValue {
        JsonValue::Object(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.to_string())
    }

    fn linux_host() -> HostCaps {
        HostCaps {
            logical_cpus: 8,
            windows: false,
        }
    }

    #[test]
    fn cargo_home_defaults_to_half_memory_up_to_2g() {
        let empty = limits(&[]);
        let worker = resolve(&empty, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cargo_home.value, "2g");
        assert_eq!(worker.cargo_home.amount, 2 * 1024 * 1024 * 1024);
        assert_eq!(worker.cargo_home.source, "role_default");
        assert_eq!(worker.cargo_home.clamped_from, None);
        let reviewer = resolve(&empty, None, "reviewer", &linux_host()).unwrap();
        assert_eq!(reviewer.cargo_home.value, "1g");
        assert_eq!(reviewer.cargo_home.amount, 1024 * 1024 * 1024);
        // An explicit value stands, up to the memory budget.
        let stored = limits(&[(
            "cargo_home",
            limits(&[("worker", text("512m")), ("reviewer", text("256m"))]),
        )]);
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cargo_home.value, "512m");
        assert_eq!(worker.cargo_home.amount, 512 * 1024 * 1024);
        assert_eq!(worker.cargo_home.source, "project_limits");
        // Above memory the scratch is clamped, with the clamp shown.
        let stored = limits(&[
            ("memory", limits(&[("worker", text("1g"))])),
            ("cargo_home", limits(&[("worker", text("4g"))])),
        ]);
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cargo_home.value, "1g");
        assert_eq!(worker.cargo_home.amount, 1024 * 1024 * 1024);
        assert_eq!(worker.cargo_home.source, "memory_clamp");
        assert_eq!(worker.cargo_home.clamped_from.as_deref(), Some("4g"));
        // Garbage refuses the resolve.
        let stored = limits(&[("cargo_home", limits(&[("worker", text("huge"))]))]);
        assert!(resolve(&stored, None, "worker", &linux_host()).is_err());
    }

    #[test]
    fn defaults_match_current_launches() {
        let empty = limits(&[]);
        let worker = resolve(&empty, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.memory.value, "6g");
        assert_eq!(worker.memory.amount, 6 * 1024 * 1024 * 1024);
        assert_eq!(worker.memory.source, "role_default");
        // 8 threads, 8 allowed agents: the machine default lands on the old
        // role values, from the machine instead of the table.
        assert_eq!(worker.cpu_cores, 2.0);
        assert_eq!(worker.cpu_source, "machine_default");
        assert_eq!(worker.cpu_pool_cores, 6.0);
        assert_eq!(worker.cpu_quota_bp, 60000);
        assert_eq!(worker.cpu_weight, SEAT_CPU_WEIGHT);
        // A computed default carries weight only: no per-scope cap.
        assert_eq!(worker.cpu_scope_cap_bp, None);
        assert_eq!(worker.processes.amount, 1024);
        assert_eq!(worker.processes.unit, "tasks");
        assert_eq!(worker.disk.value, "8g");
        assert_eq!(
            (worker.entries.amount, worker.entries.source),
            (2_000_000, "role_default")
        );
        assert_eq!(worker.launch_timeout_ms, 30_000);
        assert_eq!(worker.turn_deadline_ms, 6 * 60 * 60_000);
        let reviewer = resolve(&empty, None, "reviewer", &linux_host()).unwrap();
        assert_eq!(reviewer.memory.value, "2g");
        assert_eq!(reviewer.cpu_cores, 1.0);
        assert_eq!(reviewer.cpu_weight, SEAT_CPU_WEIGHT);
        assert_eq!(reviewer.processes.amount, 1024);
        assert_eq!(reviewer.disk.value, "8g");
    }

    #[test]
    fn space_budget_task_guard_and_pool_follow_the_machine() {
        for (logical_cpus, tasks, pool) in [
            (1, 1024, 1.0),
            (8, 1024, 6.0),
            (16, 1024, 14.0),
            (32, 2048, 30.0),
            (128, 8192, 126.0),
            (256, 8192, 254.0),
        ] {
            let host = HostCaps {
                logical_cpus,
                windows: false,
            };
            for role in ["worker", "engineer", "reviewer", "researcher"] {
                let budget = resolve(&JsonValue::Null, None, role, &host).unwrap();
                assert_eq!(budget.processes.amount, tasks, "{role} at {logical_cpus}");
                assert!(budget.cpu_shared);
                assert_eq!(budget.cpu_quota_bp, cpu_quota_basis_points(pool));
                assert_eq!(budget.cpu_weight, SEAT_CPU_WEIGHT);
                assert_eq!(budget.cpu_scope_cap_bp, None);
            }
            let dispatch = resolve(&JsonValue::Null, None, "dispatcher", &host).unwrap();
            assert_eq!((dispatch.processes.amount, dispatch.cpu_cores), (128, 1.0));
            assert!(!dispatch.cpu_shared);
            let helper = resolve_leader_check(&JsonValue::Null, None, &host).unwrap();
            assert_eq!((helper.processes.amount, helper.cpu_cores), (256, 2.0));
            assert!(!helper.cpu_shared);
        }
    }

    #[test]
    fn space_budget_explicit_sandbox_caps_win_even_when_smaller() {
        use wefton_foundation::core_error::JsonNumber;
        let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
        let raw = limits(&[
            ("executable", text("/usr/bin/bwrap")),
            ("image", text("test:1")),
            ("network", text("none")),
            ("cpus", number(2)),
            ("pidsLimit", number(8192)),
            (
                "roles",
                limits(&[(
                    "reviewer",
                    limits(&[
                        ("cpus", JsonValue::Number(JsonNumber::Float(0.5))),
                        ("pidsLimit", number(16)),
                    ]),
                )]),
            ),
        ]);
        let sandbox = crate::iso_policy::normalize_sandbox(&raw).unwrap();
        let reviewer = resolve(
            &JsonValue::Null,
            sandbox.as_ref(),
            "reviewer",
            &linux_host(),
        )
        .unwrap();
        assert_eq!(reviewer.cpu_cores, 0.5);
        assert_eq!(reviewer.cpu_scope_cap_bp, Some(5000));
        assert_eq!(reviewer.cpu_quota_bp, 60_000);
        assert_eq!(reviewer.processes.amount, 16);
        assert_eq!(reviewer.processes.source, "sandbox_file");
        let worker = resolve(&JsonValue::Null, sandbox.as_ref(), "worker", &linux_host()).unwrap();
        assert_eq!(worker.cpu_scope_cap_bp, Some(20_000));
        assert_eq!(worker.processes.amount, 8192);
    }

    #[test]
    fn machine_defaults_follow_threads_and_concurrency() {
        use wefton_foundation::core_error::JsonNumber;
        let host = HostCaps {
            logical_cpus: 26,
            windows: false,
        };
        let two = limits(&[(
            "runner",
            limits(&[("maxConcurrent", JsonValue::Number(JsonNumber::Unsigned(2)))]),
        )]);
        let worker = resolve(&two, None, "worker", &host).unwrap();
        assert_eq!(worker.cpu_pool_cores, 24.0);
        assert_eq!(worker.cpu_cores, 8.0);
        assert_eq!(worker.cpu_source, "machine_default");
        assert!(worker.cpu_weight < 100, "{}", worker.cpu_weight);
        let reviewer = resolve(&two, None, "reviewer", &host).unwrap();
        assert_eq!(reviewer.cpu_cores, 4.0);
        // Eight allowed agents on the same machine: smaller shares, halves
        // for the reviewer.
        let eight = limits(&[]);
        let worker = resolve(&eight, None, "worker", &host).unwrap();
        assert_eq!(worker.cpu_cores, 3.0);
        let reviewer = resolve(&eight, None, "reviewer", &host).unwrap();
        assert_eq!(reviewer.cpu_cores, 1.5);
    }

    #[test]
    fn stored_cpu_wins_and_checks_read_the_check_key() {
        use wefton_foundation::core_error::JsonNumber;
        let num = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
        let stored = limits(&[(
            "cpu",
            limits(&[("worker", num(6)), ("reviewer", num(2)), ("check", num(1))]),
        )]);
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(
            (worker.cpu_cores, worker.cpu_source),
            (6.0, "project_limits")
        );
        assert_eq!(worker.cpu_weight, 99);
        // A person-set value caps its own scope hard beside the weight.
        assert_eq!(worker.cpu_scope_cap_bp, Some(60000));
        // A check reads cpu.check, and falls back to the role key.
        let check = resolve_with(
            &stored,
            None,
            "worker",
            &linux_host(),
            &ResolveOpts {
                review_builds: false,
                is_check: true,
            },
        )
        .unwrap();
        assert_eq!((check.cpu_cores, check.cpu_source), (1.0, "project_limits"));
        let no_check_key = limits(&[("cpu", limits(&[("worker", num(5))]))]);
        let check = resolve_with(
            &no_check_key,
            None,
            "worker",
            &linux_host(),
            &ResolveOpts {
                review_builds: false,
                is_check: true,
            },
        )
        .unwrap();
        assert_eq!((check.cpu_cores, check.cpu_source), (5.0, "project_limits"));
    }

    #[test]
    fn rv_cpu_worker_key_caps_the_worker() {
        // 26 threads, cpu.worker=1: the pool stays 24 cores, the scope
        // carries the role weight, and the person-set key caps the scope
        // hard at 1 core beside the weight.
        use wefton_foundation::core_error::JsonNumber;
        let host = HostCaps {
            logical_cpus: 26,
            windows: false,
        };
        let stored = limits(&[(
            "cpu",
            limits(&[("worker", JsonValue::Number(JsonNumber::Unsigned(1)))]),
        )]);
        let worker = resolve(&stored, None, "worker", &host).unwrap();
        assert_eq!(worker.cpu_cores, 1.0);
        assert_eq!(worker.cpu_source, "project_limits");
        assert_eq!(worker.cpu_pool_cores, 24.0);
        assert_eq!(worker.cpu_quota_bp, 240000);
        assert_eq!(worker.cpu_weight, 4);
        assert_eq!(worker.cpu_scope_cap_bp, Some(10000));
    }

    #[test]
    fn cpu_total_key_sets_the_pool() {
        use wefton_foundation::core_error::JsonNumber;
        let stored = limits(&[(
            "cpu",
            limits(&[("total", JsonValue::Number(JsonNumber::Unsigned(3)))]),
        )]);
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cpu_pool_cores, 3.0);
        assert_eq!(worker.cpu_quota_bp, 30000);
        // The role default still follows the machine; only the pool moves.
        assert_eq!(worker.cpu_weight, 67);
        // A total outside 1..=threads cannot hold: the computed pool
        // stands in.
        let wild = limits(&[(
            "cpu",
            limits(&[("total", JsonValue::Number(JsonNumber::Unsigned(64)))]),
        )]);
        let worker = resolve(&wild, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cpu_pool_cores, 6.0);
        assert_eq!(worker.cpu_quota_bp, 60000);
    }

    #[test]
    fn reviewer_builds_resolves_worker_memory() {
        let empty = limits(&[]);
        let plain = resolve(&empty, None, "reviewer", &linux_host()).unwrap();
        assert_eq!(
            (plain.memory.value.as_str(), plain.memory.source),
            ("2g", "role_default")
        );
        let builds = resolve_with(
            &empty,
            None,
            "reviewer",
            &linux_host(),
            &ResolveOpts {
                review_builds: true,
                is_check: false,
            },
        )
        .unwrap();
        assert_eq!(
            (builds.memory.value.as_str(), builds.memory.source),
            ("6g", "review_builds")
        );
        // An explicit value still wins over the builds default.
        let stored = limits(&[("memory", limits(&[("reviewer", text("4g"))]))]);
        let builds = resolve_with(
            &stored,
            None,
            "reviewer",
            &linux_host(),
            &ResolveOpts {
                review_builds: true,
                is_check: false,
            },
        )
        .unwrap();
        assert_eq!(
            (builds.memory.value.as_str(), builds.memory.source),
            ("4g", "project_limits")
        );
    }

    #[test]
    fn entries_explicit_wins_else_default() {
        use wefton_foundation::core_error::JsonNumber;
        let stored = limits(&[(
            "entries",
            limits(&[("worker", JsonValue::Number(JsonNumber::Unsigned(5000)))]),
        )]);
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.entries.amount, 5000);
        assert_eq!(worker.entries.source, "project_limits");
        assert_eq!(worker.entries.unit, "entries");
        let reviewer = resolve(&stored, None, "reviewer", &linux_host()).unwrap();
        assert_eq!(reviewer.entries.amount, 2_000_000);
        assert_eq!(reviewer.entries.source, "role_default");
    }

    #[test]
    fn explicit_project_memory_wins_over_sandbox() {
        let stored = limits(&[(
            "memory",
            limits(&[("worker", text("4g")), ("reviewer", text("2g"))]),
        )]);
        let mut roles = BTreeMap::new();
        roles.insert(
            "worker".to_string(),
            crate::iso_policy::RoleOverrides {
                memory: Some("10g".to_string()),
                cpus: None,
                pids_limit: None,
                timeout_ms: None,
                idle_ms: None,
                tool_max_ms: None,
                total_ms: None,
                first_event_ms: None,
            },
        );
        let sandbox = SandboxPolicy {
            kind: crate::iso_policy::SandboxKind::Container,
            runtime: "bubblewrap".into(),
            executable: "/usr/bin/bwrap".into(),
            image: "name:tag".into(),
            network: wefton_contracts::platform_policy_records::NetworkMode::None,
            memory: Some("12g".into()),
            cpus: Some(4.0),
            pids_limit: Some(512),
            roles,
            state_dirs: BTreeMap::new(),
            login_dirs: BTreeMap::new(),
            worktree_roots: Vec::new(),
            data_mounts: Vec::new(),
            userns: None,
            selinux_label: None,
            egress: None,
            project_setup: None,
            env_forward: Vec::new(),
            project_mcp: None,
        };
        let budget = resolve(&stored, Some(&sandbox), "worker", &linux_host()).unwrap();
        assert_eq!(budget.memory.value, "4g");
        assert_eq!(budget.memory.source, "project_limits");
        assert_eq!((budget.cpu_cores, budget.cpu_source), (4.0, "sandbox_file"));
        // The quota is the shared pool (6 cores on this host), not the
        // agent's own share.
        assert_eq!(budget.cpu_quota_bp, 60000);
        assert_eq!(budget.processes.amount, 512);
        assert_eq!(budget.processes.source, "sandbox_file");
    }

    #[test]
    fn sandbox_memory_applies_when_project_unset() {
        let stored = limits(&[]);
        let mut roles = BTreeMap::new();
        roles.insert(
            "worker".to_string(),
            crate::iso_policy::RoleOverrides {
                memory: Some("10g".to_string()),
                cpus: None,
                pids_limit: None,
                timeout_ms: None,
                idle_ms: None,
                tool_max_ms: None,
                total_ms: None,
                first_event_ms: None,
            },
        );
        let sandbox = SandboxPolicy {
            kind: crate::iso_policy::SandboxKind::Container,
            runtime: "bubblewrap".into(),
            executable: "/usr/bin/bwrap".into(),
            image: "name:tag".into(),
            network: wefton_contracts::platform_policy_records::NetworkMode::None,
            memory: None,
            cpus: None,
            pids_limit: None,
            roles,
            state_dirs: BTreeMap::new(),
            login_dirs: BTreeMap::new(),
            worktree_roots: Vec::new(),
            data_mounts: Vec::new(),
            userns: None,
            selinux_label: None,
            egress: None,
            project_setup: None,
            env_forward: Vec::new(),
            project_mcp: None,
        };
        let budget = resolve(&stored, Some(&sandbox), "worker", &linux_host()).unwrap();
        assert_eq!(budget.memory.value, "10g");
        assert_eq!(budget.memory.source, "sandbox_file");
    }

    #[test]
    fn sandbox_file_cpu_caps_the_scope() {
        let stored = limits(&[]);
        let mut roles = BTreeMap::new();
        roles.insert(
            "worker".to_string(),
            crate::iso_policy::RoleOverrides {
                memory: None,
                cpus: Some(2.0),
                pids_limit: None,
                timeout_ms: None,
                idle_ms: None,
                tool_max_ms: None,
                total_ms: None,
                first_event_ms: None,
            },
        );
        let sandbox = SandboxPolicy {
            kind: crate::iso_policy::SandboxKind::Container,
            runtime: "bubblewrap".into(),
            executable: "/usr/bin/bwrap".into(),
            image: "name:tag".into(),
            network: wefton_contracts::platform_policy_records::NetworkMode::None,
            memory: None,
            cpus: None,
            pids_limit: None,
            roles,
            state_dirs: BTreeMap::new(),
            login_dirs: BTreeMap::new(),
            worktree_roots: Vec::new(),
            data_mounts: Vec::new(),
            userns: None,
            selinux_label: None,
            egress: None,
            project_setup: None,
            env_forward: Vec::new(),
            project_mcp: None,
        };
        let budget = resolve(&stored, Some(&sandbox), "worker", &linux_host()).unwrap();
        assert_eq!(budget.cpu_cores, 2.0);
        assert_eq!(budget.cpu_source, "sandbox_file");
        assert_eq!(budget.cpu_scope_cap_bp, Some(20000));
    }

    #[test]
    fn windows_clamps_cpu_and_processes_with_clamp_shown() {
        let host = HostCaps {
            logical_cpus: 8,
            windows: true,
        };
        let budget = resolve(&limits(&[]), None, "worker", &host).unwrap();
        // 2.0 cores of 8 logical = 2500bp, clamped to 1250bp.
        assert_eq!(budget.cpu_machine_bp, 1250);
        assert_eq!(budget.cpu_clamped_from, Some(2500));
        assert_eq!(budget.cpu_source, "host_ceiling_clamp");
        assert_eq!(budget.processes.amount, 32);
        assert_eq!(budget.processes.source, "host_ceiling_clamp");
        assert_eq!(budget.processes.clamped_from.as_deref(), Some("256"));
        assert_eq!(budget.processes.unit, "processes");
        // Linux shows no clamp for the same budget.
        let linux = resolve(&limits(&[]), None, "worker", &linux_host()).unwrap();
        assert_eq!(linux.cpu_machine_bp, 2500);
        assert_eq!(linux.cpu_clamped_from, None);
        assert_eq!(linux.processes.amount, 1024);
    }

    #[test]
    fn cpu_conversion_divides_by_logical_processors() {
        assert_eq!(cpu_machine_basis_points(2.0, 8), 2500);
        assert_eq!(cpu_machine_basis_points(1.0, 16), 625);
        assert_eq!(cpu_machine_basis_points(2.0, 0), 20000);
        assert_eq!(cpu_quota_basis_points(2.0), 20000);
        assert_eq!(cpu_quota_basis_points(0.5), 5000);
    }

    #[test]
    fn unknown_role_refused() {
        assert!(resolve(&limits(&[]), None, "intern", &linux_host()).is_err());
    }

    #[test]
    fn leader_keeps_identity_only_refusal() {
        let error = resolve(&limits(&[]), None, "leader", &linux_host()).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_identity_only".to_string()
            ))
        );
    }

    #[test]
    fn disk_explicit_wins_else_default() {
        let stored = limits(&[("disk", limits(&[("reviewer", text("16g"))]))]);
        let reviewer = resolve(&stored, None, "reviewer", &linux_host()).unwrap();
        assert_eq!(reviewer.disk.value, "16g");
        assert_eq!(reviewer.disk.source, "project_limits");
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.disk.value, "8g");
        assert_eq!(worker.disk.source, "role_default");
    }

    #[test]
    fn expected_scope_quota_is_the_cap_else_the_unshared_role_quota() {
        use wefton_foundation::core_error::JsonNumber;
        let number = |cores: f64| JsonValue::Number(JsonNumber::Float(cores));
        let empty = limits(&[]);
        // Unshared, computed: the role's own hard quota (1.0 core).
        let dispatcher = resolve(&empty, None, "dispatcher", &linux_host()).unwrap();
        assert!(!dispatcher.cpu_shared);
        assert_eq!(dispatcher.cpu_scope_cap_bp, None);
        assert_eq!(expected_scope_quota_bp(&dispatcher), Some(10000));
        // Shared, computed: weight only under the pool.
        let worker = resolve(&empty, None, "worker", &linux_host()).unwrap();
        assert!(worker.cpu_shared);
        assert_eq!(worker.cpu_scope_cap_bp, None);
        assert_eq!(expected_scope_quota_bp(&worker), None);
        // Person-set: the cap wins for both kinds of role.
        let stored = limits(&[(
            "cpu",
            limits(&[("reviewer", number(0.5)), ("worker", number(2.0))]),
        )]);
        let dispatcher = resolve(&stored, None, "dispatcher", &linux_host()).unwrap();
        assert_eq!(dispatcher.cpu_scope_cap_bp, Some(5000));
        assert_eq!(expected_scope_quota_bp(&dispatcher), Some(5000));
        let worker = resolve(&stored, None, "worker", &linux_host()).unwrap();
        assert_eq!(worker.cpu_scope_cap_bp, Some(20000));
        assert_eq!(expected_scope_quota_bp(&worker), Some(20000));
    }
}
