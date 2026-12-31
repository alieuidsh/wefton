use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::runtime_list::admissions::{
    AdmittedHelper, LocalAdmission, LocalKind, VendorEvidence,
};
use wefton_contracts::runtime_list::document::{CliBlock, EvidenceKind, HelperEntry};
use wefton_contracts::runtime_list::policy::{
    RuntimePolicy, UnverifiedDecision, UpdatePolicy, decide_unverified,
};
use wefton_contracts::runtime_list::protocol::check;
use wefton_contracts::runtime_list::resolve::{
    AdmissionKind, ResolvedIdentity, npm_platform_version, record_evidence_holds, template_row,
    vendor_evidence_verifiable,
};
use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
use wefton_contracts::runtime_list::{
    ACCEPTED_UNVERIFIED_UPDATE, CONFIRMATION_REQUIRED, HELPER_UNVERIFIED, LAUNCH_UNVERIFIED,
    LOCAL_VERIFIED, POLICY_PLATFORM_MISSING, RELEASE_EVIDENCE_PENDING, SCHEMA_UNREVIEWED,
    USER_CONFIRMED, VENDOR_EVIDENCE_FAILED, VENDOR_EVIDENCE_UNREACHABLE,
};
use wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for;

use super::runtime_evidence::{EvidenceOutcome, NpmCheck, PreVerified, npm_evidence};
use super::runtime_fetch::RuntimeListInputs;
use super::runtime_isolated::IsolatedRuntimePort;

pub(crate) const MAX_MISMATCHES: usize = 20;

pub(crate) fn helper_path(
    executable: &Path,
    exe_relpath: &str,
    helper_relpath: &str,
) -> Option<PathBuf> {
    let directory = executable.parent()?;
    let exe_dir = Path::new(exe_relpath).parent()?;
    if directory.file_name() == exe_dir.file_name() {
        let root = directory.parent()?;
        return Some(root.join(helper_relpath));
    }
    let helper = Path::new(helper_relpath);
    if helper.parent()? != exe_dir {
        return None;
    }
    Some(directory.join(helper.file_name()?))
}

pub(crate) fn file_sha256(path: &Path, deadline: Option<std::time::Instant>) -> Option<String> {
    let file = match deadline {
        Some(_) => super::host_pin::open_nonblocking(path).ok()?,
        None => std::fs::File::open(path).ok()?,
    };
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    match deadline {
        Some(end) => super::host_pin::hash_handle_with_deadline(&file, end).ok(),
        None => super::startup_probe::hash_file(&file).ok(),
    }
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn exact_helper_path(
    executable: &Path,
    exe_relpath: &str,
    helper_relpath: &str,
) -> Option<PathBuf> {
    if let Some(path) = helper_path(executable, exe_relpath, helper_relpath) {
        return Some(path);
    }
    let directory = executable.parent()?;
    Some(directory.join(helper_relpath))
}

/// Files bound to the hashes they were verified with. Every probe and launch
/// rehashes them through the held handles and refuses a changed, swapped or
/// relinked file before anything runs.
/// The bound entry for the runtime executable itself.
const EXECUTABLE: &str = "executable";

#[derive(Debug)]
pub(crate) struct CheckedClosure {
    helpers: Vec<(String, String, PathBuf, std::fs::File)>,
    /// The executable and every other verified file, rechecked like the
    /// helpers but not reported among them.
    bound: Vec<(String, String, PathBuf, std::fs::File)>,
    /// The installed package folder and the files it held when verified:
    /// a file added later is refused too.
    listing: Option<(PathBuf, Vec<String>)>,
    deadline: Option<std::time::Instant>,
}

impl CheckedClosure {
    /// Bind the executable to its verified hash, adding it to `closure` (or
    /// to an empty closure when no helper was pinned).
    pub(crate) fn bind_executable(
        closure: Option<Self>,
        path: &Path,
        sha256: &str,
    ) -> Result<Self, Refused> {
        let mut closure = closure.unwrap_or(Self {
            helpers: Vec::new(),
            bound: Vec::new(),
            listing: None,
            deadline: None,
        });
        let file = hash_bound_helper(path, sha256, EXECUTABLE, None)
            .map_err(|_| Refused::new(LAUNCH_UNVERIFIED, "binary_hash"))?;
        closure.bound.push((
            EXECUTABLE.to_owned(),
            sha256.to_owned(),
            path.to_path_buf(),
            file,
        ));
        Ok(closure)
    }

    /// Hold `relpath` under `root` open and bound to the hash read through
    /// that handle; `expected`, when given, must be that hash.
    pub(crate) fn bind_file(
        &mut self,
        root: &Path,
        relpath: &str,
        expected: Option<&str>,
    ) -> Result<String, Refused> {
        let path = relpath
            .split('/')
            .fold(root.to_path_buf(), |path, part| path.join(part));
        let (hash, file) = hash_by_handle(&path, relpath, self.deadline)?;
        if expected.is_some_and(|expected| expected != hash) {
            return Err(Refused::new(HELPER_UNVERIFIED, relpath.to_owned()));
        }
        self.bound
            .push((relpath.to_owned(), hash.clone(), path, file));
        Ok(hash)
    }

    /// Recheck the package folder's file list against `files` on every
    /// recheck from now on.
    pub(crate) fn watch_listing(&mut self, root: PathBuf, files: Vec<String>) {
        self.listing = Some((root, files));
    }

    /// Later rechecks run outside the verification deadline, like the
    /// signed-row closure's.
    pub(crate) fn without_deadline(mut self) -> Self {
        self.deadline = None;
        self
    }

    pub(crate) fn recheck(&self) -> Result<(), Refused> {
        if let Some((root, verified)) = &self.listing {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let current = super::runtime_evidence::installed_files(root, end).map_err(|stop| {
                Refused::new(
                    HELPER_UNVERIFIED,
                    match stop {
                        super::runtime_evidence::ListingStop::NotPlain(relpath) => relpath,
                        super::runtime_evidence::ListingStop::Unbounded => "installation".into(),
                    },
                )
            })?;
            if let Some(added) = current.iter().find(|file| !verified.contains(file)) {
                return Err(Refused::new(HELPER_UNVERIFIED, added.clone()));
            }
            if let Some(gone) = verified.iter().find(|file| !current.contains(file)) {
                return Err(Refused::new(HELPER_UNVERIFIED, gone.clone()));
            }
        }
        for (name, expected, candidate, file) in self.helpers.iter().chain(&self.bound) {
            let refused = || Refused::new(HELPER_UNVERIFIED, name.clone());
            // The executable runs through the held handle, so only its
            // bytes matter; every other file is found by its path.
            let by_path = name != EXECUTABLE;
            if by_path && super::host_pin::path_has_reparse(candidate) {
                return Err(refused());
            }
            if by_path && !super::host_pin::file_matches_path(file, candidate) {
                return Err(refused());
            }
            let hash = match self.deadline {
                Some(end) => {
                    super::host_pin::hash_handle_with_deadline(file, end).map_err(|reason| {
                        if reason == wefton_contracts::runtime_list::VERSION_TIMEOUT {
                            Refused::new(reason, name.clone())
                        } else {
                            refused()
                        }
                    })?
                }
                None => super::startup_probe::hash_file(file).map_err(|_| refused())?,
            };
            if hash != *expected {
                return Err(refused());
            }
            if by_path && !super::host_pin::file_matches_path(file, candidate) {
                return Err(refused());
            }
        }
        Ok(())
    }

    pub(crate) fn hashes(&self) -> Vec<(String, String)> {
        self.helpers
            .iter()
            .map(|(name, hash, _, _)| (name.clone(), hash.clone()))
            .collect()
    }

    /// The package folder this closure watches and every file it listed,
    /// each with the hash and the handle it was verified through. `None`
    /// when the closure watches no whole package; `Err` names a listed file
    /// no handle holds.
    #[cfg(target_os = "linux")]
    pub(crate) fn package_files(
        &self,
    ) -> Option<Result<(&Path, Vec<HeldPackageFile<'_>>), String>> {
        let (root, listed) = self.listing.as_ref()?;
        let mut files = Vec::new();
        for relpath in listed {
            let path = relpath
                .split('/')
                .fold(root.to_path_buf(), |path, part| path.join(part));
            let mut held = self
                .helpers
                .iter()
                .map(|entry| (entry, true))
                .chain(self.bound.iter().map(|entry| (entry, false)))
                .filter(|((_, _, candidate, _), _)| *candidate == path);
            let (Some(((name, sha256, _, file), helper)), None) = (held.next(), held.next()) else {
                return Some(Err(relpath.clone()));
            };
            files.push(HeldPackageFile {
                relpath: relpath.clone(),
                name: if name == EXECUTABLE { relpath } else { name },
                helper,
                sha256,
                file,
            });
        }
        Some(Ok((root.as_path(), files)))
    }

    /// The held files of a signed-list row laid out as the row names them:
    /// the executable at `executable_relpath` and each named helper at its
    /// signed relpath. `Err` names the row entry no handle holds.
    #[cfg(target_os = "linux")]
    pub(crate) fn signed_held_files<'a>(
        &'a self,
        executable_relpath: &'a str,
        helpers: &'a [HelperEntry],
    ) -> Result<Vec<HeldPackageFile<'a>>, String> {
        let mut files = Vec::with_capacity(helpers.len() + 1);
        let (_, sha256, _, file) = self
            .bound
            .iter()
            .find(|(name, _, _, _)| name == EXECUTABLE)
            .ok_or_else(|| executable_relpath.to_owned())?;
        files.push(HeldPackageFile {
            relpath: executable_relpath.to_owned(),
            name: executable_relpath,
            helper: false,
            sha256,
            file,
        });
        for helper in helpers {
            let (_, sha256, _, file) = self
                .helpers
                .iter()
                .find(|(name, _, _, _)| name == &helper.name)
                .ok_or_else(|| helper.name.clone())?;
            files.push(HeldPackageFile {
                relpath: helper.relpath.clone(),
                name: helper.name.as_str(),
                helper: true,
                sha256,
                file,
            });
        }
        Ok(files)
    }

    /// The closure of a verified private copy: `helpers` keep their names,
    /// every other file is named by its relative path, and the copy's file
    /// list is rechecked like an installed package's.
    #[cfg(target_os = "linux")]
    pub(crate) fn of_copy(
        helpers: Vec<(String, String, PathBuf, std::fs::File)>,
        bound: Vec<(String, String, PathBuf, std::fs::File)>,
        root: PathBuf,
        files: Vec<String>,
    ) -> Self {
        Self {
            helpers,
            bound,
            listing: Some((root, files)),
            deadline: None,
        }
    }

    pub(crate) fn template(
        executable: &Path,
        exe_relpath: &str,
        helpers: &[HelperEntry],
        deadline: Option<std::time::Instant>,
    ) -> Result<Self, Refused> {
        let mut pinned = Vec::new();
        for helper in helpers {
            let Some(candidate) = helper_path(executable, exe_relpath, &helper.relpath) else {
                continue;
            };
            let Some(hash) = file_sha256(&candidate, deadline) else {
                if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
                    return Err(Refused::new(
                        wefton_contracts::runtime_list::VERSION_TIMEOUT,
                        helper.name.clone(),
                    ));
                }
                return Err(Refused::new(HELPER_UNVERIFIED, helper.name.clone()));
            };
            let file = hash_bound_helper(&candidate, &hash, &helper.name, deadline)?;
            pinned.push((helper.name.clone(), hash, candidate, file));
        }
        Ok(Self {
            helpers: pinned,
            bound: Vec::new(),
            listing: None,
            deadline,
        })
    }
}

/// One verified file of an installed package.
#[cfg(target_os = "linux")]
pub(crate) struct HeldPackageFile<'a> {
    pub relpath: String,
    /// The helper name, or the relative path for every other file.
    pub name: &'a str,
    pub helper: bool,
    pub sha256: &'a str,
    pub file: &'a std::fs::File,
}

pub struct AdmittedCandidate {
    path: PathBuf,
    launch: String,
    sha256: String,
    closure: Option<CheckedClosure>,
}

impl AdmittedCandidate {
    pub(crate) fn new(
        path: PathBuf,
        launch: String,
        sha256: String,
        closure: Option<CheckedClosure>,
    ) -> Self {
        Self {
            path,
            launch,
            sha256,
            closure,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn launch(&self) -> &str {
        &self.launch
    }

    pub(crate) fn sha256(&self) -> &str {
        &self.sha256
    }

    pub(crate) fn closure_hashes(&self) -> Vec<(String, String)> {
        self.closure
            .as_ref()
            .map(|closure| closure.hashes())
            .unwrap_or_default()
    }

    pub(crate) fn recheck(&self) -> Result<(), Refused> {
        match &self.closure {
            Some(closure) => closure.recheck(),
            None => Ok(()),
        }
    }
}

fn hash_bound_helper(
    candidate: &Path,
    expected: &str,
    name: &str,
    deadline: Option<std::time::Instant>,
) -> Result<std::fs::File, Refused> {
    let (hash, file) = hash_by_handle(candidate, name, deadline)?;
    if hash != expected {
        return Err(Refused::new(HELPER_UNVERIFIED, name.to_owned()));
    }
    Ok(file)
}

/// Open `candidate` as a plain, non-reparse file at its own canonical path
/// and hash it through that handle, which stays open.
fn hash_by_handle(
    candidate: &Path,
    name: &str,
    deadline: Option<std::time::Instant>,
) -> Result<(String, std::fs::File), Refused> {
    let refused = || Refused::new(HELPER_UNVERIFIED, name.to_owned());
    let timed_out = || {
        Refused::new(
            wefton_contracts::runtime_list::VERSION_TIMEOUT,
            name.to_owned(),
        )
    };
    if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
        return Err(timed_out());
    }
    if super::host_pin::path_has_reparse(candidate) {
        return Err(refused());
    }
    let canonical = std::fs::canonicalize(candidate).map_err(|_| refused())?;
    if strip_verbatim(&canonical) != strip_verbatim(candidate) {
        return Err(refused());
    }
    let file = match deadline {
        Some(_) => super::host_pin::open_nonblocking(candidate).map_err(|_| refused())?,
        None => super::host_pin::open_locked(candidate).map_err(|_| refused())?,
    };
    let pinned = file.metadata().map_err(|_| refused())?;
    if !pinned.is_file() {
        return Err(refused());
    }
    if !super::host_pin::file_matches_path(&file, candidate) {
        return Err(refused());
    }
    let hash = match deadline {
        Some(end) => super::host_pin::hash_handle_with_deadline(&file, end).map_err(|reason| {
            if reason == wefton_contracts::runtime_list::VERSION_TIMEOUT {
                timed_out()
            } else {
                refused()
            }
        })?,
        None => super::startup_probe::hash_file(&file).map_err(|_| refused())?,
    };
    if !super::host_pin::file_matches_path(&file, candidate) {
        return Err(refused());
    }
    Ok((hash, file))
}

pub(crate) fn verify_signed_closure(
    block: &CliBlock,
    executable: &Path,
    sha256: &str,
    os: &str,
    arch: &str,
    deadline: Option<std::time::Instant>,
) -> Result<Option<CheckedClosure>, Refused> {
    let found = match block.row_by_hash(sha256, os, arch) {
        Ok(found) => found,
        Err(error) => return Err(Refused::new(error.reason, "vendor_evidence")),
    };
    let Some((_, row)) = found else {
        return Ok(None);
    };
    verify_helpers(executable, &row.executable.relpath, &row.helpers, deadline).map(Some)
}

pub(crate) fn verify_helpers(
    executable: &Path,
    executable_relpath: &str,
    entries: &[wefton_contracts::runtime_list::document::HelperEntry],
    deadline: Option<std::time::Instant>,
) -> Result<CheckedClosure, Refused> {
    let mut helpers = Vec::new();
    for helper in entries {
        let candidate = exact_helper_path(executable, executable_relpath, &helper.relpath)
            .ok_or_else(|| Refused::new(HELPER_UNVERIFIED, helper.name.clone()))?;
        let file = hash_bound_helper(&candidate, &helper.sha256, &helper.name, deadline)?;
        helpers.push((helper.name.clone(), helper.sha256.clone(), candidate, file));
    }
    Ok(CheckedClosure {
        helpers,
        bound: Vec::new(),
        listing: None,
        deadline,
    })
}

pub(crate) fn rfc3339(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A copy wefton fetched itself in this same setup run: the fetch verified
/// the bytes against `sri` before placing them. This travels only through
/// function arguments from the fetch to the admission; it is never read
/// from argv, the disk, or the network, so only a verified fetch can confer
/// it. Admission writes it into the local record as reviewed-table evidence.
#[derive(Debug, Clone)]
pub(crate) struct FetchedCopy {
    pub runtime: String,
    pub version: String,
    pub kind: super::runtime_staged::StagedKind,
    pub sri: String,
    pub url: String,
}

pub(crate) struct AdmissionContext<'a> {
    pub inputs: &'a RuntimeListInputs,
    pub isolated: &'a dyn IsolatedRuntimePort,
    pub records: &'a [LocalAdmission],
    pub data_dir_identity: &'a str,
    pub confirm_unsigned: bool,
    pub actor: &'a str,
    pub now: SystemTime,
    pub timeout: Duration,
    /// The runtime's trust policy from the merged list, if any.
    pub policy: Option<&'a RuntimePolicy>,
    /// The user's setting for new versions of a runtime without evidence.
    pub update_policy: UpdatePolicy,
    /// The vendor package, when it was verified before the executable ran.
    pub pre_verified: Option<&'a PreVerified>,
    /// The verified fetch behind this admission, when setup fetched the
    /// candidate itself in this same run.
    pub fetched: Option<&'a FetchedCopy>,
}

impl<'a> AdmissionContext<'a> {
    fn with_timeout(&self, timeout: Duration) -> AdmissionContext<'a> {
        AdmissionContext {
            inputs: self.inputs,
            isolated: self.isolated,
            records: self.records,
            data_dir_identity: self.data_dir_identity,
            confirm_unsigned: self.confirm_unsigned,
            actor: self.actor,
            now: self.now,
            timeout,
            policy: self.policy,
            update_policy: self.update_policy,
            pre_verified: self.pre_verified,
            fetched: self.fetched,
        }
    }
}

/// Where the executable and its helpers sit inside the vendor package, and
/// which registry document signs them, for a release that has no signed row.
/// Taken from the runtime's trust policy, or else from the newest signed row
/// of the same platform.
struct LocalTemplate {
    executable_relpath: String,
    helpers: Vec<HelperEntry>,
    egress_hosts: Vec<String>,
    npm: Option<(String, String, String)>,
}

fn local_template(
    block: &CliBlock,
    policy: Option<&RuntimePolicy>,
    version: &str,
    os: &str,
    arch: &str,
) -> Result<LocalTemplate, Refused> {
    if let Some(policy) = policy {
        let platform = policy
            .platform(os, arch)
            .ok_or_else(|| Refused::new(POLICY_PLATFORM_MISSING, "platform"))?;
        return Ok(LocalTemplate {
            executable_relpath: platform.executable.clone(),
            helpers: platform.helper_templates(),
            egress_hosts: platform.egress_hosts.clone(),
            npm: platform
                .npm_coordinates(policy.npm_package.as_deref(), version)
                .map(|coordinates| {
                    (
                        coordinates.package,
                        coordinates.document_version,
                        coordinates.package_root,
                    )
                }),
        });
    }
    if os == "windows" {
        // Windows admits a release without a signed row only through a
        // reviewed trust policy.
        return Err(Refused::new(LAUNCH_UNVERIFIED, "binary_hash"));
    }
    let Some((template_version, template)) = template_row(block, os, arch) else {
        return Err(Refused::new(LAUNCH_UNVERIFIED, "platform"));
    };
    Ok(LocalTemplate {
        executable_relpath: template.executable.relpath.clone(),
        helpers: template.helpers.clone(),
        egress_hosts: Vec::new(),
        npm: match (
            block.npm_package.as_deref(),
            npm_platform_version(template_version, template, version),
            template.package_root.as_deref(),
        ) {
            (Some(package), Some(platform_version), Some(root)) => {
                Some((package.to_owned(), platform_version, root.to_owned()))
            }
            _ => None,
        },
    })
}

#[derive(Debug, Clone)]
pub(crate) struct Admitted {
    pub identity: ResolvedIdentity,
    pub record: Option<LocalAdmission>,
    pub protocol_compatible: Option<bool>,
    pub notice: Option<(&'static str, String, String)>,
    pub contract_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub reason: &'static str,
    pub field: String,
    pub protocol_compatible: Option<bool>,
    pub mismatch: Vec<String>,
}

impl Refused {
    pub(crate) fn new(reason: &'static str, field: impl Into<String>) -> Self {
        Self {
            reason,
            field: field.into(),
            protocol_compatible: None,
            mismatch: Vec::new(),
        }
    }
}

fn text(
    reason: &'static str,
    block: &CliBlock,
    version: &str,
    sha256: &str,
    digest: &str,
    os: &str,
) -> (&'static str, String, String) {
    let (en, zh) = reason_text(
        reason,
        &TextArgs {
            runtime_id: &block.runtime_id,
            version,
            sha256,
            min_version: &block.min_version,
            contract_digest: digest,
            os,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    (reason, en, zh)
}

/// The contract's schema files, dumped by the runtime inside the sandbox. A
/// contract that pins no schema path (Muse one-shot, Copilot ACP) names no
/// files, so nothing is read and the runtime is not asked for a dump it has no
/// command for (the Copilot CLI refuses `app-server generate-json-schema`).
pub(crate) fn schema_dump(
    context: &AdmissionContext<'_>,
    candidate: &AdmittedCandidate,
    files: &[&str],
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, Refused> {
    if files.is_empty() {
        return Ok(std::collections::BTreeMap::new());
    }
    context
        .isolated
        .schema_files(candidate, files, context.timeout)
        .map_err(|_| Refused {
            protocol_compatible: Some(false),
            ..Refused::new(SCHEMA_UNREVIEWED, "schema_dump")
        })
}

/// Reviewed-table evidence for a copy setup fetched itself: the signed block
/// names `version` without platform hashes, the fetch names the same runtime
/// and version with the staged kind the runtime expects, and the evidence
/// shape is exactly what launch accepts. Anything else keeps the refusal.
fn fetched_copy_evidence(
    block: &CliBlock,
    version: &str,
    os: &str,
    arch: &str,
    kind: EvidenceKind,
    fetched: Option<&FetchedCopy>,
) -> Option<VendorEvidence> {
    let fetched = fetched?;
    if !matches!(
        kind,
        EvidenceKind::HttpsArchiveSha512 | EvidenceKind::HttpsBinarySha512
    ) {
        return None;
    }
    if fetched.runtime != block.runtime_id || fetched.version != version {
        return None;
    }
    if super::runtime_staged::policy_kind(&block.runtime_id) != Some(fetched.kind) {
        return None;
    }
    if !block.versions.iter().any(|row| row.version == version) {
        return None;
    }
    if !matches!(block.row_by_version(version, os, arch), Ok(None)) {
        return None;
    }
    let evidence = VendorEvidence {
        kind: wefton_contracts::runtime_list::admissions::REVIEWED_TABLE_FETCH.to_owned(),
        package: fetched.url.clone(),
        npm_platform_version: String::new(),
        integrity: fetched.sri.clone(),
        keyid: wefton_contracts::runtime_list::admissions::REVIEWED_TABLE_KEYID.to_owned(),
        signature: String::new(),
    };
    if wefton_contracts::runtime_list::admissions::is_reviewed_table_fetch(&evidence)
        || is_loopback_table_fetch(&evidence)
    {
        Some(evidence)
    } else {
        None
    }
}

/// The reviewed-table shape over the fixture transport: fixtures serve the
/// reviewed bytes over plain http on loopback, the one transport the fetch
/// layer admits besides https. Admission-only: the contracts predicate
/// stays https-only, and a shipped table declares public names only, so
/// production never takes this arm.
fn is_loopback_table_fetch(evidence: &VendorEvidence) -> bool {
    if !loopback_http_package(&evidence.package) {
        return false;
    }
    // The shape is exactly the reviewed-table shape: probe it through the
    // one predicate, with only the transport swapped for https.
    let mut probed = evidence.clone();
    probed.package = "https://loopback.probe.invalid/x".to_owned();
    wefton_contracts::runtime_list::admissions::is_reviewed_table_fetch(&probed)
}

/// Plain http to a loopback address literal only, mirroring the fetch
/// table's own rule: fixtures, never a real origin.
fn loopback_http_package(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let literal = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    if authority.contains(['@', ' ', '\\']) {
        return false;
    }
    literal
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

pub(crate) fn admit(
    block: &CliBlock,
    candidate: &AdmittedCandidate,
    version: &str,
    context: &AdmissionContext<'_>,
) -> Result<Admitted, Refused> {
    let admit_start = std::time::Instant::now();
    let remaining_for_schema = || {
        context
            .timeout
            .checked_sub(admit_start.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                Refused::new(
                    wefton_contracts::runtime_list::VERSION_TIMEOUT,
                    "schema_dump",
                )
            })
    };
    let (os, arch) = (context.inputs.os, context.inputs.arch);
    let Some(contract) = protocol_contract_for(&block.protocol_id) else {
        return Err(Refused::new(SCHEMA_UNREVIEWED, "protocol_id"));
    };
    block
        .check_minimum(version)
        .map_err(|error| Refused::new(error.reason, error.field))?;
    let signed_row = match block.row_by_version(version, os, arch) {
        Ok(row) => row,
        Err(error) => return Err(Refused::new(error.reason, "vendor_evidence")),
    };
    if let Some(row) = signed_row {
        if row.executable.sha256 != candidate.sha256() {
            return Err(Refused::new(LAUNCH_UNVERIFIED, "binary_hash"));
        }
        let pinned = candidate.closure_hashes();
        for helper in &row.helpers {
            if pinned
                .iter()
                .find(|(name, _)| name == &helper.name)
                .map(|(_, hash)| hash.as_str())
                != Some(helper.sha256.as_str())
            {
                return Err(Refused::new(HELPER_UNVERIFIED, helper.name.clone()));
            }
        }
        let files = contract.files();
        let scoped = context.with_timeout(remaining_for_schema()?);
        let dump = schema_dump(&scoped, candidate, &files)?;
        let report = check(contract, &|name: &str| dump.get(name).cloned());
        if !report.compatible {
            return Err(Refused {
                reason: SCHEMA_UNREVIEWED,
                field: "protocol".into(),
                protocol_compatible: Some(false),
                mismatch: report.mismatches.into_iter().take(MAX_MISMATCHES).collect(),
            });
        }
        return Ok(Admitted {
            identity: ResolvedIdentity {
                runtime_id: block.runtime_id.clone(),
                protocol_id: block.protocol_id.clone(),
                version: version.to_owned(),
                admission: AdmissionKind::Signed,
                executable_sha256: row.executable.sha256.clone(),
                executable_relpath: row.executable.relpath.clone(),
                helpers: row.helpers.clone(),
                egress_hosts: row.egress_hosts.clone(),
                evidence_verifiable: true,
            },
            record: None,
            protocol_compatible: Some(true),
            notice: None,
            contract_digest: Some(report.contract_digest),
        });
    }
    if block.runtime_id == "google.agy" {
        return Err(Refused::new(LAUNCH_UNVERIFIED, "binary_hash"));
    }
    let policy = context.policy;
    let template = local_template(block, policy, version, os, arch)?;
    let kind = policy.map_or(block.vendor_evidence_kind, |policy| policy.evidence);
    let fetched_evidence = fetched_copy_evidence(block, version, os, arch, kind, context.fetched);
    // Evidence this run accepted for a fetched copy is verified by
    // construction: the fetch proved the bytes and the arm above proved
    // the shape. Re-predicating it below would fail the fixture transport
    // the arm accepts, while the stored-evidence paths still recompute.
    // The credit covers checksum-only vendors only: npm rows still need
    // their registry signature re-checked. Read here: `kind` below is
    // shadowed by the admission kind.
    let fetched_accepted = fetched_evidence.is_some();
    let fetched_checksum_kind = matches!(
        kind,
        EvidenceKind::MetaManifestSha256
            | EvidenceKind::HttpsArchiveSha512
            | EvidenceKind::HttpsBinarySha512
    );
    if policy.is_some_and(RuntimePolicy::checksum_only) && fetched_evidence.is_none() {
        // The vendor publishes only checksums on its own host. A checksum
        // alone never admits a release: it needs a signed release row, or a
        // copy setup fetched itself carrying the fetch it verified.
        return Err(Refused::new(RELEASE_EVIDENCE_PENDING, "vendor_evidence"));
    }
    if let Some(policy) = policy
        && wefton_contracts::runtime_list::resolve::compare_for(
            &block.runtime_id,
            version,
            &policy.min_version,
        )
        .is_lt()
    {
        return Err(Refused::new(
            wefton_contracts::runtime_list::VERSION_DOWNGRADE,
            "version",
        ));
    }
    if os == "windows" && kind != EvidenceKind::NpmRegistrySignature {
        // Windows admits automatically only what the client verifies itself.
        return Err(Refused::new(LAUNCH_UNVERIFIED, "binary_hash"));
    }
    let machine_id = context
        .inputs
        .machine_id
        .as_deref()
        .ok_or_else(|| Refused::new(LAUNCH_UNVERIFIED, "machine_id"))?;
    let helper_end = std::time::Instant::now() + context.timeout;
    let template_closure = CheckedClosure::template(
        candidate.path(),
        &template.executable_relpath,
        &template.helpers,
        Some(helper_end),
    )?;
    let pinned_hashes = template_closure.hashes();
    let present: Vec<(HelperEntry, String)> = template
        .helpers
        .iter()
        .filter_map(|helper| {
            pinned_hashes
                .iter()
                .find(|(name, _)| name == &helper.name)
                .map(|(_, hash)| (helper.clone(), hash.clone()))
        })
        .collect();
    let helpers: Vec<AdmittedHelper> = present
        .iter()
        .map(|(helper, sha256)| AdmittedHelper {
            name: helper.name.clone(),
            relpath: helper.relpath.clone(),
            sha256: sha256.clone(),
        })
        .collect();
    let identity =
        |admission: AdmissionKind, recorded: &[AdmittedHelper], verified: bool| ResolvedIdentity {
            runtime_id: block.runtime_id.clone(),
            protocol_id: block.protocol_id.clone(),
            version: version.to_owned(),
            admission,
            executable_sha256: candidate.sha256().to_owned(),
            executable_relpath: template.executable_relpath.clone(),
            egress_hosts: if admission == AdmissionKind::LocalVerified && verified {
                template.egress_hosts.clone()
            } else {
                Vec::new()
            },
            evidence_verifiable: verified,
            helpers: recorded
                .iter()
                .map(|helper| HelperEntry {
                    name: helper.name.clone(),
                    relpath: helper.relpath.clone(),
                    sha256: helper.sha256.clone(),
                    gates_nested_sandbox_off: template
                        .helpers
                        .iter()
                        .any(|gate| gate.name == helper.name && gate.gates_nested_sandbox_off),
                })
                .collect(),
        };
    if let Some(record) = context.records.iter().find(|record| {
        record.is_for(&block.runtime_id, os, arch, candidate.sha256())
            && record.data_dir_identity == context.data_dir_identity
            && record.machine_id.as_deref() == Some(machine_id)
            && record.version == version
    }) {
        if !record_evidence_holds(block, policy, record) {
            return Err(Refused::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence"));
        }
        for (helper, local) in &present {
            if record
                .helpers
                .iter()
                .all(|kept| kept.name != helper.name || &kept.sha256 != local)
            {
                return Err(Refused::new(HELPER_UNVERIFIED, helper.name.clone()));
            }
        }
        // Heal: pre_verify just verified the real vendor package for this
        // same release, but the kept record carries no verifiable evidence
        // (it predates stored signatures). The install pre_verify checked
        // is the install pinned now, and the kept helpers match it, so the
        // kept record is re-stored with the verified evidence; re-running
        // setup replaces the unverifiable record with a verified one.
        let mut current = vec![(
            template.executable_relpath.clone(),
            candidate.sha256().to_owned(),
        )];
        current.extend(
            present
                .iter()
                .map(|(helper, sha)| (helper.relpath.clone(), sha.clone())),
        );
        let healed = match (&template.npm, context.pre_verified) {
            (Some((package, platform_version, _)), Some(pre))
                if record.admission == LocalKind::LocalVerified
                    && !vendor_evidence_verifiable(record, &context.inputs.npm_keys)
                    && pre.version == version
                    && pre.evidence.package == *package
                    && pre.evidence.npm_platform_version == *platform_version
                    && pre.covers(&current) =>
            {
                let mut healed = (*record).clone();
                healed.vendor_evidence = Some(pre.evidence.clone());
                Some(healed)
            }
            _ => None,
        };
        let (admission, notice) = match record.admission {
            LocalKind::LocalVerified => (AdmissionKind::LocalVerified, None),
            // A kept confirmation is still unverified, and says so each time.
            LocalKind::UserConfirmed => (
                AdmissionKind::UserConfirmed,
                Some(text(
                    USER_CONFIRMED,
                    block,
                    version,
                    candidate.sha256(),
                    &record.contract_digest,
                    os,
                )),
            ),
        };
        let stored = healed.as_ref().unwrap_or(record);
        return Ok(Admitted {
            identity: identity(
                admission,
                &stored.helpers,
                vendor_evidence_verifiable(stored, &context.inputs.npm_keys),
            ),
            record: healed,
            protocol_compatible: None,
            notice,
            contract_digest: Some(record.contract_digest.clone()),
        });
    }
    let mut unverified_notice = USER_CONFIRMED;
    let evidence = match kind {
        EvidenceKind::None => {
            let confirmed_before = context.records.iter().any(|record| {
                record.runtime_id == block.runtime_id
                    && record.os == os
                    && record.arch == arch
                    && record.admission == LocalKind::UserConfirmed
                    && record.data_dir_identity == context.data_dir_identity
                    && record.machine_id.as_deref() == Some(machine_id)
            });
            match decide_unverified(
                context.update_policy,
                context.confirm_unsigned,
                confirmed_before,
            ) {
                UnverifiedDecision::ConfirmedNow => None,
                UnverifiedDecision::AcceptedAutomatically => {
                    unverified_notice = ACCEPTED_UNVERIFIED_UPDATE;
                    None
                }
                UnverifiedDecision::NeedsConfirmation => {
                    return Err(Refused::new(
                        CONFIRMATION_REQUIRED,
                        "confirm_unsigned_runtime",
                    ));
                }
            }
        }
        EvidenceKind::MetaManifestSha256
        | EvidenceKind::HttpsArchiveSha512
        | EvidenceKind::HttpsBinarySha512 => match fetched_evidence {
            Some(evidence) => Some(evidence),
            None => return Err(Refused::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence")),
        },
        EvidenceKind::NpmRegistrySignature => {
            let Some((package, platform_version, package_root)) = template.npm.as_ref() else {
                return Err(Refused::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence"));
            };
            let (package, platform_version, package_root) = (
                package.as_str(),
                platform_version.clone(),
                package_root.as_str(),
            );
            let mut files = vec![(
                template.executable_relpath.clone(),
                candidate.sha256().to_owned(),
            )];
            files.extend(
                present
                    .iter()
                    .map(|(helper, sha)| (helper.relpath.clone(), sha.clone())),
            );
            let end = admit_start + context.timeout;
            if let Some(pre) = context.pre_verified {
                // Verified before the executable ran. The files pinned now
                // must be the ones that matched the signed package.
                if pre.version != version
                    || pre.evidence.package != package
                    || pre.evidence.npm_platform_version != platform_version
                    || !pre.covers(&files)
                {
                    return Err(Refused::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence"));
                }
                Some(pre.evidence.clone())
            } else {
                match npm_evidence(
                    context.inputs.fetch.as_ref(),
                    &context.inputs.npm_keys,
                    &NpmCheck {
                        package,
                        platform_version: &platform_version,
                        package_root,
                        files: &files,
                    },
                    end,
                ) {
                    EvidenceOutcome::Verified(evidence) => Some(evidence),
                    EvidenceOutcome::Offline(_) => {
                        return Err(Refused::new(VENDOR_EVIDENCE_UNREACHABLE, "vendor_evidence"));
                    }
                    EvidenceOutcome::Failed(_) => {
                        return Err(Refused::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence"));
                    }
                    EvidenceOutcome::Unbounded(_) => {
                        return Err(Refused::new(
                            wefton_contracts::runtime_list::VENDOR_ARCHIVE_UNBOUNDED,
                            "vendor_evidence",
                        ));
                    }
                }
            }
        }
    };
    let files = contract.files();
    let scoped = context.with_timeout(remaining_for_schema()?);
    let dump = schema_dump(&scoped, candidate, &files)?;
    let report = check(contract, &|name: &str| dump.get(name).cloned());
    if !report.compatible {
        return Err(Refused {
            reason: SCHEMA_UNREVIEWED,
            field: "protocol".into(),
            protocol_compatible: Some(false),
            mismatch: report.mismatches.into_iter().take(MAX_MISMATCHES).collect(),
        });
    }
    let (kind, admission, notice) = match evidence {
        Some(_) => (
            LocalKind::LocalVerified,
            AdmissionKind::LocalVerified,
            text(
                LOCAL_VERIFIED,
                block,
                version,
                candidate.sha256(),
                &report.contract_digest,
                os,
            ),
        ),
        None => (
            LocalKind::UserConfirmed,
            AdmissionKind::UserConfirmed,
            text(
                unverified_notice,
                block,
                version,
                candidate.sha256(),
                &report.contract_digest,
                os,
            ),
        ),
    };
    let record = LocalAdmission {
        runtime_id: block.runtime_id.clone(),
        version: version.to_owned(),
        os: os.to_owned(),
        arch: arch.to_owned(),
        admission: kind,
        executable_sha256: candidate.sha256().to_owned(),
        helpers: helpers.clone(),
        protocol_id: block.protocol_id.clone(),
        contract_digest: report.contract_digest.clone(),
        confirmed_warning: (kind == LocalKind::UserConfirmed).then(|| notice.1.clone()),
        vendor_evidence: evidence,
        data_dir_identity: context.data_dir_identity.to_owned(),
        machine_id: Some(machine_id.to_owned()),
        actor: context.actor.to_owned(),
        snapshot: None,
        admitted_at: rfc3339(context.now),
    };
    let verified = (fetched_accepted && fetched_checksum_kind)
        || vendor_evidence_verifiable(&record, &context.inputs.npm_keys);
    Ok(Admitted {
        identity: identity(admission, &helpers, verified),
        record: Some(record),
        protocol_compatible: Some(true),
        notice: Some(notice),
        contract_digest: Some(report.contract_digest.clone()),
    })
}
