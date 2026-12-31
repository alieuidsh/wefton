//! Whether this machine can run the meaning-search model, decided
//! without any download: system, processor features, memory, disk and
//! cores. Small machines in tests are made up by giving [`MeaningMachine`]
//! the values directly; the real ones are read where the setup runs.
//!
//! The weak line is measured, not guessed: a real `library index` and
//! `library find` run held to 2 cores and 4 GB by a cgroup.
//! Machines at or below that threshold warn.

/// The system the text model needs. Matches the only published
/// build in `wefton_library::parts::catalog` (Linux x86_64).
pub const MEANING_OS: &str = "linux";
pub const MEANING_ARCH: &str = "x86_64";

/// Below 1 GB of total memory the model (about 0.5 GB working set for
/// text, 1.5 GB with pictures or sound) plus its runtime and the
/// system cannot fit: the machine cannot run it.
pub const CANNOT_BELOW_MEMORY_MB: u64 = 1024;

/// Below 1 GB of free disk on the data folder's disk the download
/// (about 360 MB, up to about 900 MB with pictures and sound) plus
/// its temporary copy cannot fit.
pub const CANNOT_BELOW_DISK_MB: u64 = 1024;

/// At or below the measured box the computer may become slow: the
/// question is asked with the warning, and No is recommended.
pub const WEAK_AT_OR_BELOW_MEMORY_MB: u64 = 4096;
pub const WEAK_AT_OR_BELOW_CORES: u64 = 2;

/// What the machine looks like for the meaning-search model. All
/// values are read without any download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeaningMachine {
    /// `std::env::consts::OS`.
    pub os: String,
    /// `std::env::consts::ARCH`.
    pub arch: String,
    /// Lowercase processor feature flags (x86 `flags` from cpuinfo).
    pub cpu_features: Vec<String>,
    /// Total memory in MB.
    pub total_memory_mb: u64,
    /// Free disk in MB on the disk that holds the data folder.
    pub free_disk_mb: u64,
    /// Usable cores. Zero denotes an unavailable reading for numeric fields.
    pub cores: u64,
}

/// What the machine means for the meaning-search question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeaningClass {
    /// Do not ask; one line says why, words only.
    CannotRun(CannotReason),
    /// Ask with "this computer may become slow", No recommended.
    Weak,
    /// Ask.
    Fine,
}

/// Why a machine cannot run the model. Each maps to one bilingual
/// catalog line (`meaning.cannot.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotReason {
    System,
    Memory,
    Disk,
}

impl CannotReason {
    pub fn catalog_key(self) -> &'static str {
        match self {
            CannotReason::System => "meaning.cannot.system",
            CannotReason::Memory => "meaning.cannot.memory",
            CannotReason::Disk => "meaning.cannot.disk",
        }
    }
}

/// Classify the machine. The cannot-run gates are conservative: only
/// what certainly cannot run is not asked.
pub fn classify(machine: &MeaningMachine) -> MeaningClass {
    if (!machine.os.is_empty() && machine.os != MEANING_OS)
        || (!machine.arch.is_empty() && machine.arch != MEANING_ARCH)
    {
        return MeaningClass::CannotRun(CannotReason::System);
    }
    if machine.total_memory_mb != 0 && machine.total_memory_mb < CANNOT_BELOW_MEMORY_MB {
        return MeaningClass::CannotRun(CannotReason::Memory);
    }
    if machine.free_disk_mb != 0 && machine.free_disk_mb < CANNOT_BELOW_DISK_MB {
        return MeaningClass::CannotRun(CannotReason::Disk);
    }
    // Without AVX2 the runtime dispatches to slower code: usable,
    // but the computer may become slow.
    if !machine.cpu_features.is_empty() && !machine.cpu_features.iter().any(|flag| flag == "avx2") {
        return MeaningClass::Weak;
    }
    if machine.total_memory_mb != 0
        && (1..=WEAK_AT_OR_BELOW_MEMORY_MB).contains(&machine.total_memory_mb)
        || (1..=WEAK_AT_OR_BELOW_CORES).contains(&machine.cores)
    {
        return MeaningClass::Weak;
    }
    MeaningClass::Fine
}
