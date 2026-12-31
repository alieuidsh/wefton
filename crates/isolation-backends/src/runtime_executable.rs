#![allow(clippy::result_large_err)]
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformErrorClass};
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, LinuxBind, LinuxExecutablePort, LinuxExecutableValues, LinuxLaunchLease,
    LinuxMountAccess, VerifiedLinuxExecutable,
};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::filesystem::{EntryKind, FilesystemPort, PinnedEntry};
use wefton_transports::session_rpc::ReviewedCodexIdentity;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompanionRel {
    Sibling,
    NpmBundle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeCompanion {
    pub name: String,
    pub rel: CompanionRel,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeExecutableRow {
    pub runtime_id: String,
    pub mode: String,
    pub executable_template: String,
    pub runtime_version: String,
    pub binary_hash: String,
    pub schema_hash: String,
    pub guest_executable_path: PathBuf,
    pub companions: Vec<RuntimeCompanion>,

    pub nested_gate_helpers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeExecutableIdentity {
    pub runtime_version: String,
    pub binary_hash: String,
    pub schema_hash: String,

    pub nested_gate_helpers: Vec<String>,
}

impl RuntimeExecutableIdentity {
    pub fn from_reviewed(identity: &ReviewedCodexIdentity) -> Self {
        Self {
            runtime_version: identity.runtime_version.into(),
            binary_hash: identity.binary_hash.into(),
            schema_hash: identity.schema_hash.into(),
            nested_gate_helpers: identity
                .nested_gate_helpers
                .iter()
                .map(|name| name.to_string())
                .collect(),
        }
    }
}

pub fn codex_executable_identity() -> RuntimeExecutableIdentity {
    RuntimeExecutableIdentity::from_reviewed(
        &wefton_transports::session_rpc::reviewed_codex_identity(),
    )
}

pub fn codex_executable_row() -> RuntimeExecutableRow {
    let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
    RuntimeExecutableRow {
        runtime_id: reviewed.runtime_id.into(),
        mode: "app-server".into(),
        executable_template: "install:codex".into(),
        runtime_version: reviewed.runtime_version.into(),
        binary_hash: reviewed.binary_hash.into(),
        schema_hash: reviewed.schema_hash.into(),
        nested_gate_helpers: reviewed
            .nested_gate_helpers
            .iter()
            .map(|name| name.to_string())
            .collect(),
        guest_executable_path: PathBuf::from("/opt/wefton/codex"),
        companions: vec![
            RuntimeCompanion {
                name: "codex-code-mode-host".into(),
                rel: CompanionRel::Sibling,
                hash: reviewed.linux_code_mode_host_hash.into(),
            },
            RuntimeCompanion {
                name: "codex-resources/bwrap".into(),
                rel: CompanionRel::NpmBundle,
                hash: reviewed.linux_bwrap_hash.into(),
            },
            RuntimeCompanion {
                name: "codex-path/rg".into(),
                rel: CompanionRel::NpmBundle,
                hash: reviewed.linux_rg_hash.into(),
            },
        ],
    }
}

pub fn codex_admitted_row(identity: &ReviewedCodexIdentity) -> RuntimeExecutableRow {
    if identity.runtime_version.is_empty() || identity.binary_hash.is_empty() {
        return codex_executable_row();
    }
    let compiled = codex_executable_row();
    let mut companions = compiled.companions;
    for companion in &mut companions {
        if let Some(hash) = match companion.name.as_str() {
            "codex-code-mode-host" => Some(&identity.linux_code_mode_host_hash),
            "codex-resources/bwrap" => Some(&identity.linux_bwrap_hash),
            "codex-path/rg" => Some(&identity.linux_rg_hash),
            _ => None,
        } {
            companion.hash = (*hash).to_string();
        }
    }
    RuntimeExecutableRow {
        runtime_version: identity.runtime_version.into(),
        binary_hash: identity.binary_hash.into(),
        schema_hash: identity.schema_hash.into(),
        nested_gate_helpers: identity
            .nested_gate_helpers
            .iter()
            .map(|name| name.to_string())
            .collect(),
        companions,
        ..compiled
    }
}

pub fn admitted_row_from_catalog_profile(
    value: &JsonValue,
    identity: &ReviewedCodexIdentity,
) -> Option<RuntimeExecutableRow> {
    if identity.runtime_version.is_empty() || identity.binary_hash.is_empty() {
        return row_from_catalog_profile(value, &codex_executable_identity());
    }
    let mut row =
        row_from_catalog_profile(value, &RuntimeExecutableIdentity::from_reviewed(identity))?;
    for companion in &mut row.companions {
        if let Some(hash) = match companion.name.as_str() {
            "codex-code-mode-host" => Some(&identity.linux_code_mode_host_hash),
            "codex-resources/bwrap" => Some(&identity.linux_bwrap_hash),
            "codex-path/rg" => Some(&identity.linux_rg_hash),
            _ => None,
        } {
            companion.hash = (*hash).to_string();
        }
    }
    if !row.valid() {
        return None;
    }
    Some(row)
}

fn text(row: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_guest_path(path: &str) -> bool {
    path.starts_with('/') && !path.contains('\0') && !path.split('/').any(|part| part == "..")
}

fn valid_name(name: &str, rel: &CompanionRel) -> bool {
    if name.starts_with('/')
        || name.contains(['\\', ':'])
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return false;
    }
    if *rel == CompanionRel::Sibling && name.contains('/') {
        return false;
    }
    true
}

impl RuntimeExecutableRow {
    fn valid(&self) -> bool {
        if self.runtime_id.is_empty()
            || self.mode.is_empty()
            || self.executable_template.is_empty()
            || self.runtime_version.is_empty()
            || self.schema_hash.is_empty()
            || !valid_hash(&self.binary_hash)
            || !self
                .guest_executable_path
                .to_str()
                .is_some_and(valid_guest_path)
        {
            return false;
        }
        if self.mode == "acp"
            && !wefton_contracts::runtime_list::community::valid_pins(
                self.companions.iter().map(|c| c.name.as_str()),
            )
        {
            return false;
        }
        let mut names = std::collections::BTreeSet::new();
        for companion in &self.companions {
            if self
                .guest_executable_path
                .file_name()
                .is_some_and(|file| Path::new(&companion.name).starts_with(file))
                || !valid_name(&companion.name, &companion.rel)
                || !valid_hash(&companion.hash)
                || !names.insert(&companion.name)
            {
                return false;
            }
        }
        true
    }
}

pub fn row_from_catalog_profile(
    value: &JsonValue,
    identity: &RuntimeExecutableIdentity,
) -> Option<RuntimeExecutableRow> {
    let JsonValue::Object(row) = value else {
        return None;
    };
    let guest = text(row, "guest_executable_path")?;
    let guest_executable_path = PathBuf::from(&guest);
    if !valid_guest_path(&guest) {
        return None;
    }
    let Some(JsonValue::Array(items)) = row.get("companions") else {
        return None;
    };
    let mut companions = Vec::new();
    for item in items {
        let JsonValue::Object(entry) = item else {
            return None;
        };
        let name = text(entry, "name")?;
        let rel = match text(entry, "rel")?.as_str() {
            "sibling" => CompanionRel::Sibling,
            "npm-bundle" => CompanionRel::NpmBundle,
            _ => return None,
        };
        let hash = text(entry, "hash")?;
        companions.push(RuntimeCompanion { name, rel, hash });
    }
    let row = RuntimeExecutableRow {
        runtime_id: text(row, "runtime_id")?,
        mode: text(row, "mode")?,
        executable_template: text(row, "executable_template")?,
        runtime_version: identity.runtime_version.clone(),
        binary_hash: identity.binary_hash.clone(),
        schema_hash: identity.schema_hash.clone(),
        nested_gate_helpers: identity.nested_gate_helpers.clone(),
        guest_executable_path,
        companions,
    };
    if !row.valid() {
        return None;
    }
    Some(row)
}

pub struct RuntimeExecutableOwner {
    filesystem: Arc<dyn FilesystemPort>,
    bubblewrap: PathBuf,
    row: RuntimeExecutableRow,
}
struct Admission {
    request: BackendSpawnRequest,
    values: LinuxExecutableValues,
    executable: Box<dyn PinnedEntry>,
    executable_file: HeldFile,
    companions: Vec<PinnedCompanion>,
    wrapper: Box<dyn PinnedEntry>,
    filesystem: Arc<dyn FilesystemPort>,
    row: RuntimeExecutableRow,
    /// The shared `.in-use` lock on the fetched or snapshot folder the
    /// vendor runs from, held for as long as this launch lives. `None`
    /// where the executable is not a versioned copy, on platforms without
    /// a shared-lock mechanism, or when the lock could not be taken: the
    /// launch proceeds either way, and the pruning treats a lock it never
    /// sees as a folder no session holds.
    _in_use: Option<wefton_process::in_use::InUseLock>,
}
struct PinnedCompanion {
    name: String,
    source: PathBuf,
    pin: Box<dyn PinnedEntry>,
    file: HeldFile,
    hash: String,
}

struct HeldFile {
    file: Mutex<File>,
    source: PathBuf,

    #[cfg(test)]
    original: PathBuf,
    #[cfg(target_os = "linux")]
    control: wefton_execution_ports::process::ControlFdRef,
}
impl HeldFile {
    fn open(path: &Path, pin: &dyn PinnedEntry) -> Option<Self> {
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let identity = pin.identity()?;
            if identity.device != metadata.dev() || identity.inode != metadata.ino() {
                return None;
            }
        }
        pin.check().ok()?;
        #[cfg(target_os = "linux")]
        let (source, control) = {
            let fd = std::os::fd::OwnedFd::from(file.try_clone().ok()?);
            let control = wefton_process::process_group::controls::register(fd).ok()?;
            let Some(number) = wefton_process::process_group::controls::fd_number(&control) else {
                wefton_process::process_group::controls::unregister(&control);
                return None;
            };
            (PathBuf::from(format!("/proc/self/fd/{number}")), control)
        };
        #[cfg(not(target_os = "linux"))]
        let source = path.to_path_buf();
        Some(Self {
            file: Mutex::new(file),
            source,
            #[cfg(test)]
            original: path.to_path_buf(),
            #[cfg(target_os = "linux")]
            control,
        })
    }
    #[cfg(target_os = "linux")]
    fn inherited(&self) -> Option<wefton_execution_ports::process::InheritedFd> {
        use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd};
        let source = self.control.clone();
        let target = wefton_process::process_group::controls::fd_number(&source)?;
        Some(InheritedFd {
            target,
            source,
            purpose: ControlFdPurpose::MountSource,
        })
    }
    fn fingerprint(&self, end: std::time::Instant) -> Option<String> {
        #[cfg(test)]
        if let Some(digest) = FINGERPRINT_OVERRIDE
            .lock()
            .ok()
            .and_then(|table| table.get(self.original.as_path()).cloned())
        {
            return Some(digest);
        }
        let file = self.file.lock().ok()?;
        crate::file_digest::sha256_of(&file, &mut |_| std::time::Instant::now() >= end).ok()
    }
}

#[cfg(target_os = "linux")]
impl Drop for HeldFile {
    fn drop(&mut self) {
        wefton_process::process_group::controls::unregister(&self.control);
    }
}

fn failure(r: &BackendSpawnRequest, reason: &str) -> PlatformError {
    crate::runtime_owner_common::error(r, PlatformErrorClass::Unconfirmed, reason)
}
fn companion_failure(r: &BackendSpawnRequest, name: &str, reason: &str) -> PlatformError {
    let mut error = failure(r, reason);
    error
        .message_args
        .insert("field".into(), JsonValue::String(name.into()));
    error
}

#[cfg(test)]
static FINGERPRINT_OVERRIDE: std::sync::Mutex<
    std::collections::BTreeMap<std::path::PathBuf, String>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
pub fn test_override_fingerprint(path: &std::path::Path, digest: &str) {
    FINGERPRINT_OVERRIDE
        .lock()
        .map(|mut table| table.insert(path.to_path_buf(), digest.to_string()))
        .ok();
}

#[cfg(test)]
pub fn test_clear_fingerprint_overrides() {
    FINGERPRINT_OVERRIDE
        .lock()
        .map(|mut table| table.clear())
        .ok();
}

#[cfg(all(test, target_os = "linux"))]
fn fingerprint(path: &Path, end: std::time::Instant) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if let Some(digest) = FINGERPRINT_OVERRIDE
        .lock()
        .ok()
        .and_then(|table| table.get(path).cloned())
    {
        return Some(digest);
    }
    let mut file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 16384];
    loop {
        if std::time::Instant::now() >= end {
            return None;
        }
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Some(
        digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}
fn evidence_matches(r: &BackendSpawnRequest, row: &RuntimeExecutableRow) -> bool {
    r.policy.version_evidence.as_ref().is_some_and(|e| {
        e.runtime_id == row.runtime_id
            && e.runtime_id == r.runtime_id
            && e.runtime_version == row.runtime_version
            && e.runtime_version == r.version.selected_version
            && e.binary_hash == row.binary_hash
            && e.schema_hash == row.schema_hash
            && !e.evidence_ref.is_empty()
            && e.evidence_ref == r.version.verification_record_ref
            && e.evidence_ref == r.version.capability_record_ref
            && std::time::SystemTime::now() < e.expires_at
    })
}
fn pinned_file(fs: &dyn FilesystemPort, path: &Path) -> Option<Box<dyn PinnedEntry>> {
    if !path.is_absolute() || std::fs::canonicalize(path).ok()?.as_path() != path {
        return None;
    }
    let pin = fs.checked_path(path, false).ok()?;
    pin.check().ok()?;
    if !matches!(pin.identity().map(|i| i.kind), Some(EntryKind::File)) {
        return None;
    }
    Some(pin)
}

impl PinnedCompanion {
    fn acquire(
        fs: &dyn FilesystemPort,
        r: &BackendSpawnRequest,
        name: String,
        source: PathBuf,
        hash: String,
        end: std::time::Instant,
    ) -> Result<Self, PlatformError> {
        let pin = pinned_file(fs, &source).ok_or_else(|| {
            companion_failure(r, &name, "linux_executable_companion_identity_unconfirmed")
        })?;
        let file = HeldFile::open(&source, pin.as_ref()).ok_or_else(|| {
            companion_failure(r, &name, "linux_executable_companion_identity_unconfirmed")
        })?;
        let companion = Self {
            name,
            source,
            pin,
            file,
            hash,
        };
        companion.verify(r, end)?;
        Ok(companion)
    }

    fn verify(
        &self,
        r: &BackendSpawnRequest,
        end: std::time::Instant,
    ) -> Result<(), PlatformError> {
        let identity_failure = || {
            companion_failure(
                r,
                &self.name,
                "linux_executable_companion_identity_unconfirmed",
            )
        };
        if self.pin.check().is_err() {
            return Err(identity_failure());
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            if r.mode != "acp"
                && !std::fs::metadata(&self.source)
                    .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
            {
                return Err(identity_failure());
            }
        }
        if self.file.fingerprint(end).as_deref() != Some(self.hash.as_str()) {
            return Err(companion_failure(
                r,
                &self.name,
                "linux_executable_companion_digest_unconfirmed",
            ));
        }
        if self.pin.check().is_err() {
            return Err(identity_failure());
        }
        Ok(())
    }

    fn read_only_bind(&self, guest_dir: &Path) -> LinuxBind {
        LinuxBind {
            source_identity: self.source.to_string_lossy().into_owned(),
            source: self.file.source.clone(),
            destination: guest_dir.join(&self.name),
            access: LinuxMountAccess::ReadOnly,
        }
    }
}

/// The fetched install dir for one pi version: a signed fetch places
/// the install under `<version>-<os>-<arch>~<12-hex-sri-prefix>/`, a
/// legacy table fetch without the suffix. The install is the one the
/// admitted program was found in: when the executable sits under one of
/// this version's install dirs, that dir answers (it must carry a
/// receipt, like every install). Otherwise — a private verified copy or
/// an exact copy at another path — the single install with a receipt
/// answers, and two installs refuse as ambiguous instead of mounting
/// the first one. Anything else in the folder is ignored, links never
/// count, and the listing is bounded like the setup listing.
#[cfg(target_os = "linux")]
fn pi_install_dir(
    fetched_id: &Path,
    base: &str,
    executable: &Path,
) -> Result<PathBuf, &'static str> {
    use wefton_host_state::release_tree::read_release_receipt;
    const MAX_VERSION_DIRS: usize = 64;
    const NO_RECEIPT: &str = "pi_folder_no_receipt";
    const AMBIGUOUS: &str = "pi_folder_ambiguous";
    let well_formed = |name: &str| {
        name == base
            || name
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix('~'))
                .is_some_and(|suffix| {
                    suffix.len() == 12
                        && suffix
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
    };
    // The admitted program names its own install: a second build of the
    // same version never hides the one the program runs from, and a
    // receipt-less dir never borrows another dir's receipt.
    if let Ok(under) = executable.strip_prefix(fetched_id)
        && let Some(first) = under.components().next()
        && let Some(name) = first.as_os_str().to_str()
    {
        if !well_formed(name) {
            return Err(NO_RECEIPT);
        }
        let home = fetched_id.join(first.as_os_str());
        return match read_release_receipt(&home) {
            Some(_) => Ok(home),
            None => Err(NO_RECEIPT),
        };
    }
    let exact = fetched_id.join(base);
    if read_release_receipt(&exact).is_some() {
        return Ok(exact);
    }
    let entries = std::fs::read_dir(fetched_id).map_err(|_| NO_RECEIPT)?;
    let mut suffixed: Vec<PathBuf> = Vec::new();
    for entry in entries.take(MAX_VERSION_DIRS) {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(suffix) = name
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('~'))
        else {
            continue;
        };
        if suffix.len() != 12
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        let candidate = fetched_id.join(entry.file_name());
        let Ok(meta) = candidate.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if read_release_receipt(&candidate).is_none() {
            continue;
        }
        suffixed.push(candidate);
    }
    suffixed.sort();
    let mut found = suffixed.into_iter();
    match (found.next(), found.next()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(NO_RECEIPT),
        // Two builds of one version while the program runs from a copy:
        // neither is "the" install, so neither mounts.
        (Some(_), Some(_)) => Err(AMBIGUOUS),
    }
}

/// Prove a pi folder is exactly a pi release before it mounts: the
/// fetched install's receipt names the release, its digest is recomputed
/// with pinned descriptors, and every file of the folder must match the
/// install's files under the release executable's parent folder. The
/// budget is the launch's own remaining deadline. Anything else is
/// refused with the reason. Returns the folder to mount: a program that runs
/// from its private verified copy, which holds only the program and its named
/// helpers, gets the rest of the release from the fetched install.
#[cfg(target_os = "linux")]
fn verify_pi_folder(
    r: &BackendSpawnRequest,
    executable: &Path,
    end: std::time::Instant,
) -> Result<PathBuf, PlatformError> {
    use wefton_host_state::release_tree::{read_release_receipt, verify_release_subtree};
    let fetched_id = Path::new(&r.scope.data_dir_identity)
        .join("runtimes")
        .join("fetched")
        .join(&r.runtime_id);
    let base = format!(
        "{}-{}-{}",
        r.version.selected_version,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let install =
        pi_install_dir(&fetched_id, &base, executable).map_err(|reason| failure(r, reason))?;
    let receipt =
        read_release_receipt(&install).ok_or_else(|| failure(r, "pi_folder_no_receipt"))?;
    if receipt.runtime_id != r.runtime_id
        || receipt.version != r.version.selected_version
        || receipt.os != std::env::consts::OS
        || receipt.arch != std::env::consts::ARCH
    {
        return Err(failure(r, "pi_folder_receipt_mismatch"));
    }
    let exe_parent = Path::new(&receipt.executable)
        .parent()
        .and_then(|parent| parent.to_str())
        .unwrap_or("");
    let copies = Path::new(&r.scope.data_dir_identity)
        .join("runtimes")
        .join("snapshots");
    let folder = if executable.starts_with(&copies) {
        install.join(exe_parent)
    } else {
        executable
            .parent()
            .ok_or_else(|| failure(r, "linux_executable_binding_unconfirmed"))?
            .to_path_buf()
    };
    let budget = end.saturating_duration_since(std::time::Instant::now());
    verify_release_subtree(&folder, &install, exe_parent, budget)
        .map(|_| folder)
        .map_err(|error| {
            let mut failure = failure(r, error.reason);
            failure
                .message_args
                .insert("detail".into(), JsonValue::String(error.detail));
            failure
        })
}

/// A file of the package that holds the executable (`<root>/bin/<program>`).
/// An installed package carries its manifest. The verified copy in the data
/// folder holds only the listed files, so there the file itself is the sign.
/// Its digest is checked like every companion's.
fn bundle_file(executable: &Path, name: &str) -> Option<PathBuf> {
    let bin = executable.parent()?;
    let root = bin.parent()?;
    let file = root.join(name);
    (bin.ends_with("bin") && (root.join("codex-package.json").is_file() || file.is_file()))
        .then_some(file)
}

impl RuntimeExecutableOwner {
    pub fn new(
        filesystem: Arc<dyn FilesystemPort>,
        bubblewrap: PathBuf,
        row: RuntimeExecutableRow,
    ) -> Option<Self> {
        if !bubblewrap.is_absolute() || !row.valid() {
            return None;
        }
        Some(Self {
            filesystem,
            bubblewrap,
            row,
        })
    }
    pub fn row(&self) -> &RuntimeExecutableRow {
        &self.row
    }
}
impl LinuxExecutablePort for RuntimeExecutableOwner {
    fn acquire_executable(
        &self,
        r: &BackendSpawnRequest,
        profile: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        if !crate::runtime_owner_common::deadline(r) {
            return Err(crate::runtime_owner_common::error(
                r,
                PlatformErrorClass::Deadline,
                "linux_executable_deadline",
            ));
        }
        profile.revalidate(r)?;
        let end = std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(r.deadline.remaining_ms))
            .ok_or_else(|| failure(r, "linux_executable_deadline"))?;
        if !evidence_matches(r, &self.row)
            || r.runtime_id != self.row.runtime_id
            || r.mode != self.row.mode
            || r.version.selected_version != self.row.runtime_version
            || r.version.runtime_id != r.runtime_id
            || r.version.mode != r.mode
            || r.version.install_id != r.lease.install_id
            || r.version.install_id != r.policy.install_identity
            || r.version.verification_record_ref.is_empty()
            || r.version.capability_record_ref.is_empty()
            || profile.values().executable_ref != self.row.executable_template
        {
            return Err(failure(r, "linux_executable_binding_unconfirmed"));
        }
        // For a runtime verified against its vendor's signed package this is
        // the private read-only copy of that package in the data folder, not
        // the vendor's install: the companions below resolve next to it, so
        // every file bound into the sandbox comes from the verified copy.
        let path = PathBuf::from(&r.version.canonical_executable_identity);
        let pin = pinned_file(self.filesystem.as_ref(), &path)
            .ok_or_else(|| failure(r, "linux_executable_identity_unconfirmed"))?;
        let executable_file = HeldFile::open(&path, pin.as_ref())
            .ok_or_else(|| failure(r, "linux_executable_identity_unconfirmed"))?;
        let wrapper = pinned_file(self.filesystem.as_ref(), &self.bubblewrap)
            .ok_or_else(|| failure(r, "linux_wrapper_identity_unconfirmed"))?;
        let hashing = std::time::Instant::now();
        let digest = executable_file.fingerprint(end);
        crate::launch_record::step(
            Path::new(&r.scope.data_dir_identity),
            &r.work.agent_id,
            "hash",
            hashing.elapsed(),
        );
        if !crate::runtime_owner_common::deadline(r)
            || digest.as_deref() != Some(self.row.binary_hash.as_str())
            || !crate::runtime_owner_common::deadline(r)
            || pin.check().is_err()
            || wrapper.check().is_err()
        {
            return Err(failure(r, "linux_executable_digest_unconfirmed"));
        }
        let guest = self.row.guest_executable_path.clone();
        let Some(guest_dir) = guest.parent().map(Path::to_path_buf) else {
            return Err(failure(r, "linux_executable_binding_unconfirmed"));
        };
        let mut companions = Vec::new();
        let mut files = Vec::new();
        for companion in &self.row.companions {
            let source = match companion.rel {
                CompanionRel::Sibling => path.with_file_name(&companion.name),
                CompanionRel::NpmBundle => match bundle_file(&path, &companion.name) {
                    Some(file) => file,
                    None => continue,
                },
            };
            files.push((companion.name.clone(), source, companion.hash.clone()));
        }
        for (name, source, hash) in files {
            companions.push(PinnedCompanion::acquire(
                self.filesystem.as_ref(),
                r,
                name,
                source,
                hash,
                end,
            )?);
        }
        let mut installation_mounts = vec![LinuxBind {
            source_identity: r.version.canonical_executable_identity.clone(),
            source: executable_file.source.clone(),
            destination: guest.clone(),
            access: LinuxMountAccess::ReadOnly,
        }];
        installation_mounts.extend(
            companions
                .iter()
                .map(|companion| companion.read_only_bind(&guest_dir)),
        );
        if self.row.runtime_id == "pi.pi" {
            // pi ships as one binary inside a resource folder (theme,
            // native, wasm, assets): the sandbox sees the whole folder
            // read-only at the binary's guest directory, with the
            // verified binary mounted over it, so the executed bytes stay
            // pinned to the admitted hash. What mounts is exactly a pi
            // release: the folder wefton fetched and verified, or a folder
            // at another path whose files all match the release's receipt;
            // never the parent folder of a given path on its word.
            #[cfg(target_os = "linux")]
            let folder = verify_pi_folder(r, &path, end)?;
            #[cfg(not(target_os = "linux"))]
            let Some(folder) = path.parent().map(Path::to_path_buf) else {
                return Err(failure(r, "linux_executable_binding_unconfirmed"));
            };
            installation_mounts.insert(
                0,
                LinuxBind {
                    source_identity: folder.to_string_lossy().into_owned(),
                    source: folder,
                    destination: guest_dir.clone(),
                    access: LinuxMountAccess::ReadOnly,
                },
            );
        }
        let values = LinuxExecutableValues {
            bubblewrap_host_executable: self.bubblewrap.clone(),
            runtime_guest_executable: guest,
            runtime_executable_identity: r.version.canonical_executable_identity.clone(),
            installation_mounts,
        };
        // The vendor runs from this verified copy: hold the shared
        // `.in-use` lock on its folder for as long as the launch lives, so
        // the pruning leaves the folder alone. Best effort, never fatal.
        let in_use = wefton_process::in_use::folder_for_path(&path)
            .and_then(|folder| wefton_process::in_use::hold_shared(&folder));
        Ok(Box::new(Admission {
            request: r.clone(),
            values,
            executable: pin,
            executable_file,
            companions,
            wrapper,
            filesystem: self.filesystem.clone(),
            row: self.row.clone(),
            _in_use: in_use,
        }))
    }
}
impl LinuxLaunchLease for Admission {
    fn revalidate(&self, current: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if !crate::runtime_owner_common::deadline(current) {
            return Err(crate::runtime_owner_common::error(
                current,
                PlatformErrorClass::Deadline,
                "linux_executable_deadline",
            ));
        }
        let end = std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(
                current.deadline.remaining_ms,
            ))
            .ok_or_else(|| failure(current, "linux_executable_deadline"))?;
        if !crate::runtime_owner_common::matches(&self.request, current)
            || !evidence_matches(current, &self.row)
            || self.executable.check().is_err()
            || self.wrapper.check().is_err()
            || self.executable_file.fingerprint(end).as_deref()
                != Some(self.row.binary_hash.as_str())
            || self.executable.check().is_err()
            || !crate::runtime_owner_common::deadline(current)
        {
            return Err(failure(current, "linux_executable_identity_unconfirmed"));
        }
        for companion in &self.companions {
            companion.verify(current, end)?;
        }
        #[cfg(target_os = "linux")]
        if self.row.runtime_id == "pi.pi" {
            // The folder check runs again at launch: a swapped folder
            // refuses here even if it verified at acquire time.
            let path = PathBuf::from(&current.version.canonical_executable_identity);
            verify_pi_folder(current, &path, end)?;
        }
        Ok(())
    }
}
impl VerifiedLinuxExecutable for Admission {
    fn values(&self) -> &LinuxExecutableValues {
        &self.values
    }

    fn binary_hash(&self) -> Option<&str> {
        Some(&self.row.binary_hash)
    }

    fn nested_sandbox_off_allowed(&self) -> bool {
        self.row.nested_gate_helpers.iter().all(|name| {
            self.companions.iter().any(|companion| {
                companion.name == *name
                    || companion
                        .name
                        .rsplit('/')
                        .next()
                        .is_some_and(|base| base == name)
            })
        })
    }
    fn inherited_fds(&self) -> Vec<wefton_execution_ports::process::InheritedFd> {
        #[cfg(target_os = "linux")]
        {
            std::iter::once(&self.executable_file)
                .chain(self.companions.iter().map(|item| &item.file))
                .filter_map(HeldFile::inherited)
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }
    fn host_file_exists(
        &self,
        path: &Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(self
            .filesystem
            .probe_path(path)?
            .is_some_and(|(_, directory)| !directory))
    }
}
#[cfg(all(test, target_os = "linux"))]
#[path = "runtime_executable_pinning_tests.rs"]
mod tests;

#[test]
fn retained_companion_cannot_cover_executable() {
    let mut row = codex_executable_row();
    row.mode = "acp".into();
    row.companions.truncate(1);
    row.guest_executable_path = "/opt/wefton/acp".into();
    assert!(row.valid());
    for name in ["acp", "codex", "assets/demo.bundle"] {
        row.companions[0].name = name.into();
        assert!(!row.valid(), "{name}");
    }
    row.guest_executable_path = "/opt/wefton/renamed".into();
    row.companions[0].name = "renamed".into();
    assert!(!row.valid());
}

#[cfg(all(test, target_os = "linux"))]
mod bundle_tests {
    use super::*;

    #[test]
    fn a_verified_copy_without_the_manifest_still_has_its_helpers() {
        let root = crate::test_scratch::Scratch::new("bundle").unwrap();
        let program = root.join("bin/codex");
        let helper = root.join("codex-resources/bwrap");
        for file in [&program, &helper] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        assert_eq!(bundle_file(&program, "codex-resources/bwrap"), Some(helper));
        assert_eq!(bundle_file(&program, "codex-path/rg"), None);
        assert_eq!(
            bundle_file(&root.join("codex"), "codex-resources/bwrap"),
            None
        );
    }
}
