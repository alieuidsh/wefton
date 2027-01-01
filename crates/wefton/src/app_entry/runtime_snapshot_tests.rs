//! The verified private copy: what runs is byte for byte what was verified,
//! whatever happens to the vendor folder after the last check.

use super::*;
use crate::app_entry::host_admission::{AdmittedCandidate, CheckedClosure};
use crate::app_entry::runtime_test_support::snapshot_tempdir;
use std::os::unix::fs::MetadataExt;
use wefton_contracts::runtime_list::admissions::{LocalAdmission, LocalKind, VendorEvidence};
use wefton_contracts::runtime_list::document::HelperEntry;

/// Prints the hash of the file it runs as, from inside the sandbox.
const EXE: &[u8] = b"#!/bin/sh\nset -e\nsum=$(sha256sum \"$0\")\necho \"${sum%% *}\"\n";
const HOST: &[u8] = b"#!/bin/sh\necho code-mode-host\n";
const BWRAP: &[u8] = b"#!/bin/sh\necho bundled-bwrap\n";
const RG: &[u8] = b"#!/bin/sh\necho bundled-rg\n";
const VERSION_FILE: &[u8] = b"{\"name\":\"@openai/codex\",\"version\":\"0.174.0\"}";
const LICENSE: &[u8] = b"license text";

// Launch request fixtures, as the launch backend's own tests build them.
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionEvidence,
    LaunchVersionIdentity, LeasePurpose, NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformError, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, LinuxLaunchLease, LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec,
};
use wefton_isolation_backends::runtime_executable::RuntimeExecutableRow;

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
#[rustfmt::skip]
fn deadline() -> PlatformDeadline { PlatformDeadline { operation_id: "op-spawn-1".to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline(), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

fn apply_row(request: &mut BackendSpawnRequest, row: &RuntimeExecutableRow, executable: &Path) {
    request.runtime_id = row.runtime_id.clone();
    request.mode = row.mode.clone();
    request.work.runtime_id = row.runtime_id.clone();
    request.work.mode = row.mode.clone();
    request.lease.runtime_id = row.runtime_id.clone();
    request.version.runtime_id = row.runtime_id.clone();
    request.version.mode = row.mode.clone();
    request.version.selected_version = row.runtime_version.clone();
    request.version.canonical_executable_identity = executable.to_str().unwrap().to_string();
    request.version.capability_record_ref = request.version.verification_record_ref.clone();
    request.policy.version_evidence = Some(LaunchVersionEvidence {
        runtime_id: row.runtime_id.clone(),
        runtime_version: row.runtime_version.clone(),
        schema_hash: row.schema_hash.clone(),
        binary_hash: row.binary_hash.clone(),
        evidence_ref: request.version.verification_record_ref.clone(),
        expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(60),
    });
}

struct StubProfile {
    values: LinuxProfileValues,
}

fn stub_profile(_: &BackendSpawnRequest, executable_ref: &str) -> StubProfile {
    StubProfile {
        values: LinuxProfileValues {
            profile_revision_ref: "revision".into(),
            executable_ref: executable_ref.into(),
            argv_template: vec!["app-server".into()],
            cwd_alias: "/work".into(),
            state_ref: "policy:stateIdentity".into(),
            state_destination: "/var/lib/wefton-state".into(),
            state_home_env: "STATE_HOME".into(),
            sign_in: LinuxSignInSpec {
                destination: "/auth".into(),
                state_link: "/var/lib/wefton-state/auth.json".into(),
                link_target: "/auth/auth.json".into(),
                refresh_access: LinuxMountAccess::ReadOnly,
            },
            extra_read_refs: vec![],
            extra_write_refs: vec![],
            extra_enumeration_refs: vec![],
            env_fixes: Default::default(),
            additional_env_fixes: Default::default(),
            transport_settings_ref: "settings".into(),
            guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into(),
        },
    }
}

impl LinuxLaunchLease for StubProfile {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl AdmittedLinuxProfile for StubProfile {
    fn values(&self) -> &LinuxProfileValues {
        &self.values
    }
}

fn sha(bytes: &[u8]) -> String {
    wefton_contracts::runtime_list::hex(&Sha256::digest(bytes))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// A vendor package laid out as npm installs it.
fn install(root: &Path) {
    for (relpath, bytes, mode) in [
        ("bin/codex", EXE, 0o755),
        ("bin/codex-code-mode-host", HOST, 0o755),
        ("codex-resources/bwrap", BWRAP, 0o755),
        ("codex-path/rg", RG, 0o755),
        ("codex-package.json", VERSION_FILE, 0o644),
        ("codex-resources/licenses/LICENSE.txt", LICENSE, 0o644),
    ] {
        let path = root.join(relpath);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn helpers() -> Vec<HelperEntry> {
    [
        (
            "codex-code-mode-host",
            "bin/codex-code-mode-host",
            HOST,
            true,
        ),
        ("bwrap", "codex-resources/bwrap", BWRAP, true),
        ("rg", "codex-path/rg", RG, false),
    ]
    .into_iter()
    .map(|(name, relpath, bytes, gates)| HelperEntry {
        name: name.into(),
        relpath: relpath.into(),
        sha256: sha(bytes),
        gates_nested_sandbox_off: gates,
    })
    .collect()
}

/// The closure a signed-list row leaves: the executable and its named
/// helpers pinned by their verified hashes, with no install folder watched
/// (the layout is fixed by the signed row).
fn signed_closure(root: &Path) -> CheckedClosure {
    let executable = root.join("bin/codex");
    let closure = CheckedClosure::template(&executable, "bin/codex", &helpers(), None).unwrap();
    CheckedClosure::bind_executable(Some(closure), &executable, &sha(EXE)).unwrap()
}

fn signed_held<'a>(
    closure: &'a CheckedClosure,
    helpers: &'a [HelperEntry],
) -> Vec<crate::app_entry::host_admission::HeldPackageFile<'a>> {
    closure
        .signed_held_files("bin/codex", helpers)
        .expect("the row names only held files")
}

/// The closure pre-verification leaves: helpers pinned by the template,
/// every other listed file bound, the folder's list watched, then the
/// executable bound by the caller.
fn verified_closure(root: &Path) -> CheckedClosure {
    let executable = root.join("bin/codex");
    let mut closure = CheckedClosure::template(&executable, "bin/codex", &helpers(), None).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let listing = crate::app_entry::runtime_evidence::installed_files(root, end).unwrap();
    for relpath in &listing {
        if relpath == "bin/codex" || helpers().iter().any(|helper| &helper.relpath == relpath) {
            continue;
        }
        closure.bind_file(root, relpath, None).unwrap();
    }
    closure.watch_listing(root.to_path_buf(), listing);
    CheckedClosure::bind_executable(Some(closure), &executable, &sha(EXE)).unwrap()
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

/// Rewrite the vendor executable in place (same inode) and replace a
/// helper by rename (new inode), as an updater racing the launch would.
fn tamper(vendor: &Path) -> (u64, u64) {
    let executable = vendor.join("bin/codex");
    let before = std::fs::metadata(&executable).unwrap().ino();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&executable)
        .unwrap();
    file.write_all(b"#!/bin/sh\necho tampered-executable\n\n\n\n\n")
        .unwrap();
    drop(file);
    assert_eq!(std::fs::metadata(&executable).unwrap().ino(), before);
    let helper = vendor.join("bin/codex-code-mode-host");
    let old = std::fs::metadata(&helper).unwrap().ino();
    let swap = vendor.join("bin/.host-swap");
    std::fs::write(&swap, b"#!/bin/sh\necho tampered-helper\n").unwrap();
    std::fs::set_permissions(&swap, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&swap, &helper).unwrap();
    let new = std::fs::metadata(&helper).unwrap().ino();
    assert_ne!(old, new, "the helper was replaced by rename");
    (before, new)
}

fn tampered(vendor: &Path) -> bool {
    std::fs::read(vendor.join("bin/codex")).unwrap() != EXE
        && std::fs::read(vendor.join("bin/codex-code-mode-host")).unwrap() != HOST
}

#[test]
fn the_copy_holds_the_verified_files_read_only_under_their_digest() {
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let snapshot = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let copy = snapshots_dir(data.path()).join(&snapshot.digest);
    assert_eq!(snapshot.executable(), copy.join("bin/codex"));
    for (relpath, bytes, executable) in [
        ("bin/codex", EXE, true),
        ("bin/codex-code-mode-host", HOST, true),
        ("codex-resources/bwrap", BWRAP, true),
        ("codex-path/rg", RG, true),
        ("codex-package.json", VERSION_FILE, false),
        ("codex-resources/licenses/LICENSE.txt", LICENSE, false),
    ] {
        let path = copy.join(relpath);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{relpath}");
        assert_eq!(
            mode(&path),
            if executable { 0o500 } else { 0o400 },
            "{relpath}"
        );
    }
    for folder in [
        copy.clone(),
        copy.join("bin"),
        copy.join("codex-resources"),
        copy.join("codex-resources/licenses"),
        copy.join("codex-path"),
    ] {
        assert_eq!(mode(&folder), 0o500, "{}", folder.display());
    }
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(copy.join("bin/codex"))
            .is_err()
            || running_as_root(),
        "the copy is not writable"
    );
    // The copy's closure keeps the helper names the admission records.
    let mut names: Vec<String> = snapshot
        .closure
        .hashes()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    assert_eq!(names, ["bwrap", "codex-code-mode-host", "rg"]);
    snapshot.closure.recheck().unwrap();
    // The same package gives the same copy, reused after a rehash.
    let again = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &verified_closure(vendor.path()),
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    assert_eq!(again.digest, snapshot.digest);
    // Another runtime with the same files never shares the copy.
    let other = take(
        data.path(),
        "other.runtime",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    assert_ne!(other.digest, snapshot.digest);
}

fn running_as_root() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|metadata| metadata.uid() == 0)
}

#[test]
fn a_kept_copy_that_no_longer_matches_is_replaced_before_use() {
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let first = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let digest = first.digest.clone();
    // The first snapshot's install lock frees with it (production drops
    // the snapshot at handoff); the retake replaces under its own holds.
    drop(first);
    let copy = snapshots_dir(data.path()).join(&digest);
    // Damage the kept copy as only the same user could.
    std::fs::set_permissions(
        copy.join("codex-path"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::set_permissions(
        copy.join("codex-path/rg"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(copy.join("codex-path/rg"), b"damaged").unwrap();
    std::fs::write(copy.join("codex-path/extra"), b"planted").unwrap();
    let second = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    assert_eq!(second.digest, digest);
    assert_eq!(std::fs::read(copy.join("codex-path/rg")).unwrap(), RG);
    assert!(!copy.join("codex-path/extra").exists());
    assert_eq!(mode(&copy.join("codex-path")), 0o500);
    second.closure.recheck().unwrap();
}

#[test]
fn an_old_group_readable_copy_is_tightened_on_reuse_not_reported_as_changed() {
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let first = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let digest = first.digest.clone();
    let copy = snapshots_dir(data.path()).join(&first.digest);
    drop(first);
    // Wear the modes an older wefton left: group-readable files and folders.
    for (relpath, old) in [
        ("bin/codex", 0o555),
        ("bin/codex-code-mode-host", 0o555),
        ("codex-resources/bwrap", 0o555),
        ("codex-path/rg", 0o555),
        ("codex-package.json", 0o444),
        ("codex-resources/licenses/LICENSE.txt", 0o444),
    ] {
        std::fs::set_permissions(copy.join(relpath), std::fs::Permissions::from_mode(old)).unwrap();
    }
    for folder in [
        copy.clone(),
        copy.join("bin"),
        copy.join("codex-resources"),
        copy.join("codex-resources/licenses"),
        copy.join("codex-path"),
    ] {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    // Reuse tightens the old modes to owner-only; the verified bytes still
    // verify, so nothing is reported as changed.
    let second = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &verified_closure(vendor.path()),
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    assert_eq!(second.digest, digest);
    for (relpath, executable) in [
        ("bin/codex", true),
        ("bin/codex-code-mode-host", true),
        ("codex-resources/bwrap", true),
        ("codex-path/rg", true),
        ("codex-package.json", false),
        ("codex-resources/licenses/LICENSE.txt", false),
    ] {
        assert_eq!(
            mode(&copy.join(relpath)),
            if executable { 0o500 } else { 0o400 },
            "{relpath}"
        );
    }
    for folder in [
        copy.clone(),
        copy.join("bin"),
        copy.join("codex-resources"),
        copy.join("codex-resources/licenses"),
        copy.join("codex-path"),
    ] {
        assert_eq!(mode(&folder), 0o500, "{}", folder.display());
    }
    second.closure.recheck().unwrap();
}

#[test]
fn a_vendor_change_before_the_copy_is_refused_and_leaves_no_copy() {
    // Changed in place after it was verified: the copy hashes what it
    // writes and refuses it.
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(vendor.path().join("codex-path/rg"))
        .unwrap();
    file.write_all(b"\n# changed\n").unwrap();
    drop(file);
    let stop = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .err()
    .unwrap();
    assert_eq!(stop, SnapshotStop::Changed("codex-path/rg".into()));
    let left: Vec<_> = std::fs::read_dir(snapshots_dir(data.path()))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "no copy and no staging folder is left");
    // A file added after verification is refused too.
    let vendor = tempfile::tempdir().unwrap();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    std::fs::write(vendor.path().join("bin/planted.so"), b"planted").unwrap();
    let stop = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .err()
    .unwrap();
    assert_eq!(stop, SnapshotStop::Changed("bin/planted.so".into()));
}

/// ACCEPTANCE: after the last recheck and before.
/// the spawn, the vendor executable is rewritten in place and a helper is
/// replaced by rename. The probe still runs the verified bytes: the sandbox
/// sees the copy, not the vendor folder.
#[test]
fn real_iso_probe_after_the_recheck_runs_the_verified_copy_not_the_changed_vendor_files() {
    use crate::app_entry::runtime_isolated::{
        BubblewrapRuntimeLaunch, IsolatedRuntimePort, after_recheck,
    };
    use crate::app_entry::runtime_test_support::{bwrap_path, bwrap_unavailable};
    if bwrap_unavailable() {
        return;
    }
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    let scratch = tempfile::tempdir().unwrap();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let snapshot = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let candidate = AdmittedCandidate::new(
        snapshot.executable().to_path_buf(),
        snapshot.executable().to_string_lossy().into_owned(),
        sha(EXE),
        Some(snapshot.closure),
    );
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = ran.clone();
    let path = vendor.path().to_path_buf();
    after_recheck::set(move || {
        if !flag.get() {
            tamper(&path);
            flag.set(true);
        }
    });
    let launch = BubblewrapRuntimeLaunch::new(bwrap_path(), scratch.path().to_path_buf());
    let line = launch.version_line(&candidate, std::time::Duration::from_secs(30));
    after_recheck::clear();
    assert!(ran.get(), "the vendor folder changed after the recheck");
    assert!(tampered(vendor.path()));
    assert_eq!(
        line.as_deref(),
        Ok(sha(EXE).as_str()),
        "the sandbox ran the verified executable"
    );
    // The copy is untouched, and the next probe's recheck still passes.
    candidate.recheck().unwrap();
}

/// ACCEPTANCE: the product launch resolves the.
/// executable and every helper from the copy it was admitted at, rechecks
/// the copy, and binds it read-only at the paths the runtime expects; a
/// vendor executable rewritten in place and a helper replaced by rename
/// after that check, before the spawn, do not reach the sandbox.
#[test]
fn real_iso_launch_binds_the_verified_copy_and_every_helper_after_vendor_changes() {
    use crate::app_entry::runtime_test_support::{bwrap_path, bwrap_unavailable};
    use wefton_execution_ports::linux_launch_inputs::LinuxExecutablePort;
    if bwrap_unavailable() {
        return;
    }
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let snapshot = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let identity = wefton_transports::session_rpc::ReviewedCodexIdentity {
        runtime_version: "0.174.0",
        binary_hash: leak(sha(EXE)),
        linux_code_mode_host_hash: leak(sha(HOST)),
        linux_bwrap_hash: leak(sha(BWRAP)),
        linux_rg_hash: leak(sha(RG)),
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    };
    let row = wefton_isolation_backends::runtime_executable::codex_admitted_row(&identity);
    let mut request = spawn_request();
    apply_row(&mut request, &row, snapshot.executable());
    let filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort> =
        std::sync::Arc::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap(),
        );
    let bwrap = bwrap_path();
    let owner = wefton_isolation_backends::runtime_executable::RuntimeExecutableOwner::new(
        filesystem,
        bwrap.clone(),
        row.clone(),
    )
    .unwrap();
    let profile = stub_profile(&request, &row.executable_template);
    let admission = owner.acquire_executable(&request, &profile).unwrap();
    // The vendor folder changes after the check, before the spawn.
    tamper(vendor.path());
    assert!(tampered(vendor.path()));
    admission.revalidate(&request).unwrap();
    let values = admission.values();
    let mut expected = std::collections::BTreeMap::new();
    for bind in &values.installation_mounts {
        assert!(
            bind.source_identity
                .starts_with(snapshots_dir(data.path()).to_str().unwrap()),
            "bound from the copy: {}",
            bind.source_identity
        );
        let relpath = Path::new(&bind.source_identity)
            .strip_prefix(snapshots_dir(data.path()).join(&snapshot.digest))
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        expected.insert(bind.destination.to_str().unwrap().to_owned(), relpath);
    }
    assert_eq!(
        expected.values().cloned().collect::<Vec<_>>(),
        [
            "bin/codex",
            "bin/codex-code-mode-host",
            "codex-path/rg",
            "codex-resources/bwrap",
        ],
        "the executable and every helper come from the copy"
    );
    let mut argv: Vec<String> = [
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/opt",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for bind in &values.installation_mounts {
        argv.push("--ro-bind".into());
        argv.push(bind.source.to_string_lossy().into_owned());
        argv.push(bind.destination.to_string_lossy().into_owned());
    }
    argv.push("--".into());
    argv.push("/usr/bin/sha256sum".into());
    argv.extend(expected.keys().cloned());
    let spawn = wefton_execution_ports::process::ProcessSpawnRequest {
        command: bwrap.to_string_lossy().into_owned(),
        argv,
        cwd: data.path().to_path_buf(),
        environment: Default::default(),
        controls: wefton_execution_ports::process::SpawnControls {
            cgroup: None,
            inherited_fds: admission.inherited_fds(),
            stdio_null: false,
            systemd_scope_oom: false,
        },
        deadline: deadline(),
    };
    let child = wefton_process::process_group::spawn_group_leader(&spawn).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the sandbox ran: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let seen: std::collections::BTreeMap<String, String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect();
    let verified = |relpath: &str| match relpath {
        "bin/codex" => sha(EXE),
        "bin/codex-code-mode-host" => sha(HOST),
        "codex-resources/bwrap" => sha(BWRAP),
        "codex-path/rg" => sha(RG),
        other => panic!("unexpected {other}"),
    };
    for (destination, relpath) in &expected {
        assert_eq!(
            seen.get(destination),
            Some(&verified(relpath)),
            "{destination} in the sandbox is the verified {relpath}"
        );
    }
}

#[test]
fn signed_row_copy_maps_the_row_layout_and_rehashes_it() {
    let vendor = tempfile::tempdir().unwrap();
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    install(vendor.path());
    let closure = signed_closure(vendor.path());
    let row_helpers = helpers();
    let snapshot = take_signed(
        data.path(),
        "openai.codex",
        "bin/codex",
        signed_held(&closure, &row_helpers),
        exclusion(data.path()).as_ref(),
    )
    .expect("the signed row copies");
    let copy = snapshots_dir(data.path()).join(&snapshot.digest);
    assert_eq!(snapshot.executable(), copy.join("bin/codex"));
    // Only the row's files are copied, laid out as the row names them,
    // with the vendor's execute bits.
    for (relpath, bytes, executable) in [
        ("bin/codex", EXE, true),
        ("bin/codex-code-mode-host", HOST, true),
        ("codex-resources/bwrap", BWRAP, true),
        ("codex-path/rg", RG, true),
    ] {
        let path = copy.join(relpath);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{relpath}");
        assert_eq!(
            mode(&path),
            if executable { 0o500 } else { 0o400 },
            "{relpath}"
        );
    }
    assert!(
        !copy.join("codex-package.json").exists()
            && !copy.join("codex-path").join("extra").exists(),
        "no file outside the row is copied"
    );
    // The copy's closure keeps the helper names the admission records.
    let mut names: Vec<String> = snapshot
        .closure
        .hashes()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    assert_eq!(names, ["bwrap", "codex-code-mode-host", "rg"]);
    snapshot.closure.recheck().unwrap();
    // The same row gives the same copy, reused after a rehash.
    let again_closure = signed_closure(vendor.path());
    let again_helpers = helpers();
    let again = take_signed(
        data.path(),
        "openai.codex",
        "bin/codex",
        signed_held(&again_closure, &again_helpers),
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    assert_eq!(again.digest, snapshot.digest);
}

#[test]
fn signed_row_copy_never_recreates_a_removed_root() {
    let vendor = tempfile::tempdir().unwrap();
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    install(vendor.path());
    let closure = signed_closure(vendor.path());
    let row_helpers = helpers();
    let root = data.path().to_path_buf();
    std::fs::remove_dir_all(&root).unwrap();
    let stop = take_signed(
        &root,
        "openai.codex",
        "bin/codex",
        signed_held(&closure, &row_helpers),
        exclusion(&root).as_ref(),
    )
    .err()
    .unwrap();
    assert!(matches!(stop, SnapshotStop::Io(_)), "{stop:?}");
    assert!(
        !root.exists(),
        "the snapshot must not recreate a removed root"
    );
}

#[test]
fn signed_row_change_while_copying_is_refused_and_leaves_no_copy() {
    // Changed in place after it was verified: the copy hashes what it
    // writes and refuses it.
    let vendor = tempfile::tempdir().unwrap();
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    install(vendor.path());
    let closure = signed_closure(vendor.path());
    std::fs::write(
        vendor.path().join("codex-path/rg"),
        b"#!/bin/sh\necho changed\n",
    )
    .unwrap();
    let row_helpers = helpers();
    let stop = take_signed(
        data.path(),
        "openai.codex",
        "bin/codex",
        signed_held(&closure, &row_helpers),
        exclusion(data.path()).as_ref(),
    )
    .err()
    .unwrap();
    assert_eq!(stop, SnapshotStop::Changed("codex-path/rg".into()));
    let left: Vec<_> = std::fs::read_dir(snapshots_dir(data.path()))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "no copy and no staging folder is left");
    // A row entry no handle holds is refused too.
    let vendor = tempfile::tempdir().unwrap();
    install(vendor.path());
    let closure = signed_closure(vendor.path());
    let missing = closure
        .signed_held_files(
            "bin/codex",
            &[HelperEntry {
                name: "planted".into(),
                relpath: "bin/planted".into(),
                sha256: "0".repeat(64),
                gates_nested_sandbox_off: false,
            }],
        )
        .err()
        .unwrap();
    assert_eq!(missing, "planted");
}

/// ACCEPTANCE: a byte changed in the installed file after admission.
/// does not reach the launched copy: the copy was hashed while it was
/// written from the verified handles, and the sandbox binds the copy.
#[test]
fn signed_row_post_admission_change_does_not_reach_the_copy() {
    let vendor = tempfile::tempdir().unwrap();
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    install(vendor.path());
    let closure = signed_closure(vendor.path());
    let row_helpers = helpers();
    let snapshot = take_signed(
        data.path(),
        "openai.codex",
        "bin/codex",
        signed_held(&closure, &row_helpers),
        exclusion(data.path()).as_ref(),
    )
    .expect("the signed row copies");
    // The updater rewrites the installed executable in place and replaces a
    // helper by rename after admission, before the launch.
    tamper(vendor.path());
    assert!(tampered(vendor.path()));
    let copy = snapshots_dir(data.path()).join(&snapshot.digest);
    assert_eq!(std::fs::read(copy.join("bin/codex")).unwrap(), EXE);
    assert_eq!(
        std::fs::read(copy.join("bin/codex-code-mode-host")).unwrap(),
        HOST
    );
    snapshot.closure.recheck().unwrap();
}

fn record(runtime: &str, digest: &str, admitted_at: &str) -> LocalAdmission {
    LocalAdmission {
        runtime_id: runtime.into(),
        version: "0.174.0".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: "a".repeat(64),
        helpers: Vec::new(),
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "c".repeat(64),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: "0.174.0-linux-x64".into(),
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: "fixture".into(),
        }),
        data_dir_identity: "/data".into(),
        machine_id: Some("machine".into()),
        actor: "human:op".into(),
        confirmed_warning: None,
        snapshot: Some(digest.into()),
        admitted_at: admitted_at.into(),
    }
}

/// A read-only folder standing for one kept copy.
fn exclusion(data: &Path) -> std::sync::Arc<dyn wefton_artifacts::native_lease::InstallExclusion> {
    super::super::install_exclusion::data_dir_exclusion(data.to_path_buf())
}

fn kept_copy(data: &Path, name: &str) -> PathBuf {
    let path = snapshots_dir(data).join(name);
    std::fs::create_dir_all(path.join("bin")).unwrap();
    std::fs::write(path.join("bin/codex"), b"x").unwrap();
    // Every copy carries the lock file, as take-time creation does.
    std::fs::write(path.join(wefton_process::in_use::IN_USE_FILE), b"").unwrap();
    std::fs::set_permissions(
        path.join(wefton_process::in_use::IN_USE_FILE),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::fs::set_permissions(
        path.join("bin/codex"),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    std::fs::set_permissions(path.join("bin"), std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500)).unwrap();
    path
}

#[test]
fn a_referenced_old_snapshot_survives_pruning_without_a_numeric_limit() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let copies: Vec<PathBuf> = (1..=7)
        .map(|n| kept_copy(data.path(), &digest(n)))
        .collect();
    let staging = kept_copy(data.path(), ".staging-left-over");
    let records = [
        record("openai.codex", &digest(1), "2026-12-01T00:00:00Z"),
        record("openai.codex", &digest(2), "2026-12-02T00:00:00Z"),
        record("openai.codex", &digest(3), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(4), "2026-12-04T00:00:00Z"),
        record("github.copilot", &digest(5), "2026-12-01T00:00:00Z"),
    ];
    // The copy in use is the oldest admission's; every referenced copy is
    // kept all the same, however many there are.
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "a clean pass reports nothing");
    let kept: Vec<bool> = copies.iter().map(|copy| copy.exists()).collect();
    assert_eq!(
        kept,
        [true, true, true, true, true, false, false],
        "kept: every referenced copy, old or new; gone: the unreferenced ones"
    );
    assert!(!staging.exists(), "a left-over staging folder goes");
}

#[test]
fn ready_signed_snapshot_is_kept_without_an_admission_record() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let copies: Vec<_> = (1..=4)
        .map(|n| kept_copy(data.path(), &digest(n)))
        .collect();
    let records = [
        record("openai.codex", &digest(1), "2026-12-01T00:00:00Z"),
        record("openai.codex", &digest(2), "2026-12-02T00:00:00Z"),
    ];
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(2),
            &[digest(3)],
            exclusion(data.path()).as_ref(),
        )
        .is_none()
    );
    assert_eq!(
        copies.iter().map(|copy| copy.exists()).collect::<Vec<_>>(),
        [true, true, true, false]
    );
}

#[test]
fn three_upgrades_without_references_to_the_old_ones_leave_current_and_previous() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let copies: Vec<PathBuf> = (1..=4)
        .map(|n| kept_copy(data.path(), &digest(n)))
        .collect();
    // Creation order is the upgrade order; pin it down so "previous" is the
    // third copy whatever the filesystem's timestamp granularity.
    for (n, copy) in copies.iter().enumerate() {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + n as u64);
        std::fs::File::open(copy).unwrap().set_modified(at).unwrap();
    }
    // Only the current copy is still referenced.
    let records = [record("openai.codex", &digest(4), "2026-12-04T00:00:00Z")];
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(4),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "a clean pass reports nothing");
    let kept: Vec<bool> = copies.iter().map(|copy| copy.exists()).collect();
    assert_eq!(
        kept,
        [false, false, true, true],
        "exactly current + previous remain"
    );
}

/// A store folder held read-only for a failure test, restored writable on
/// the way out so the temp dir still cleans up, even on panic.
struct RestoreStore<'a> {
    path: &'a Path,
}

impl Drop for RestoreStore<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.path, std::fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn a_copy_a_session_runs_from_survives_pruning_then_goes() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let current = kept_copy(data.path(), &digest(1));
    let victim = kept_copy(data.path(), &digest(2));
    let previous = kept_copy(data.path(), &digest(3));
    let records = [
        record("openai.codex", &digest(3), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(1), "2026-12-04T00:00:00Z"),
    ];
    // A session running from the victim holds the shared lock.
    let held = wefton_process::in_use::hold_shared(&victim).expect("shared lock");
    // Staying is not a failure: the pass is clean and the copy stays.
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "a held folder is kept without a report");
    assert!(victim.exists(), "the copy in use stays for the next pass");
    // The lock was taken before the mode changed: a held folder keeps
    // its read-only mode, so the next launch still reuses it.
    assert_eq!(mode(&victim), 0o500, "a held folder stays read-only");
    // A crash lets go of the lock by itself; letting go frees the folder.
    drop(held);
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "a clean pass reports nothing");
    assert!(!victim.exists(), "the freed folder goes");
    assert!(current.exists(), "current is untouched");
    assert!(previous.exists(), "previous is untouched");
}

#[test]
fn read_only_folders_inside_do_not_stop_the_removal() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let _current = kept_copy(data.path(), &digest(1));
    let victim = kept_copy(data.path(), &digest(2));
    let _previous = kept_copy(data.path(), &digest(3));
    // A nested read-only tree inside the victim, as an archive can leave.
    // The victim is read-only from the fixture, so open it for the setup.
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let nested = victim.join("nested").join("deep");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("file"), b"x").unwrap();
    std::fs::set_permissions(nested.join("file"), std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::set_permissions(
        victim.join("nested"),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let records = [
        record("openai.codex", &digest(3), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(1), "2026-12-04T00:00:00Z"),
    ];
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "a clean pass reports nothing");
    assert!(!victim.exists(), "the victim goes with its read-only tree");
}

#[test]
fn an_unremovable_entry_is_kept_and_reported_once() {
    if running_as_root() {
        eprintln!("SKIP: privileged user bypasses file permissions");
        return; // ownership alone lets root unlink from a read-only folder
    }
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let current = kept_copy(data.path(), &digest(1));
    let previous = kept_copy(data.path(), &digest(7));
    let victim = kept_copy(data.path(), &digest(2));
    let store = snapshots_dir(data.path());
    let _restore = RestoreStore { path: &store };
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
    let records = [
        record("openai.codex", &digest(7), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(1), "2026-12-04T00:00:00Z"),
    ];
    // The launch continues: `prune` returns normally with one report.
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    )
    .expect("the pass reports the failure");
    assert_eq!(report.line(), PruneReport.line());
    assert!(
        victim.exists(),
        "the unremovable entry is kept for the retry"
    );
    assert!(current.join("bin/codex").exists(), "current is untouched");
    assert!(previous.join("bin/codex").exists(), "previous is untouched");
}

#[test]
fn the_prune_report_is_one_bilingual_line_without_internal_ids() {
    let line = PruneReport.line();
    assert_eq!(
        line,
        "Snapshot cleanup for the runtimes/snapshots folder did not finish and will be retried next time / runtimes/snapshots 資料夾的快照清理未完成，下次會重試"
    );
    assert_eq!(line.lines().count(), 1, "exactly one line per pass");
    assert!(
        line.contains("runtimes/snapshots"),
        "names the snapshot folder"
    );
    assert!(
        line.contains("will be retried next time"),
        "says it will be retried"
    );
    assert!(
        line.contains("重試"),
        "Traditional Chinese follows the English"
    );
    let digest = "a".repeat(64);
    assert!(
        !line.contains(digest.as_str()),
        "no digest in the line: {line}"
    );
}

#[test]
fn prune_reports_an_unreadable_store_and_ignores_a_missing_one() {
    // A data root that is a file: the store cannot even be opened.
    let data = snapshot_tempdir();
    let file = data.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    let report = prune(
        &file,
        &[],
        "openai.codex",
        &"c".repeat(64),
        &[],
        exclusion(&file).as_ref(),
    );
    assert!(report.is_some(), "an unreadable store is reported");
    // No store at all: nothing to prune, nothing to report.
    let empty = snapshot_tempdir();
    assert!(
        prune(
            empty.path(),
            &[],
            "openai.codex",
            "c",
            &[],
            exclusion(empty.path()).as_ref()
        )
        .is_none()
    );
    // `runtimes` present but `snapshots` absent: same, nothing to do.
    std::fs::create_dir_all(empty.path().join("runtimes")).unwrap();
    assert!(
        prune(
            empty.path(),
            &[],
            "openai.codex",
            "c",
            &[],
            exclusion(empty.path()).as_ref()
        )
        .is_none()
    );
}

#[test]
fn a_symlinked_store_is_skipped_and_nothing_outside_is_touched() {
    let data = snapshot_tempdir();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("sentinel.txt");
    std::fs::write(&sentinel, b"untouched").unwrap();
    let decoy = outside.path().join("decoy-snapshot");
    std::fs::create_dir_all(decoy.join("bin")).unwrap();
    std::fs::write(decoy.join("bin/codex"), b"x").unwrap();
    let mut before: Vec<PathBuf> = std::fs::read_dir(outside.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    before.sort();
    std::fs::create_dir_all(data.path().join("runtimes")).unwrap();
    std::os::unix::fs::symlink(outside.path(), data.path().join("runtimes/snapshots")).unwrap();
    let report = prune(
        data.path(),
        &[],
        "openai.codex",
        &"c".repeat(64),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(
        report.is_some(),
        "a linked store is skipped with the one-line report"
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched");
    assert!(
        decoy.join("bin/codex").exists(),
        "nothing outside is removed"
    );
    let mut after: Vec<PathBuf> = std::fs::read_dir(outside.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    after.sort();
    assert_eq!(before, after, "nothing outside is added either");
}

#[test]
fn a_linked_runtimes_folder_or_a_non_directory_store_is_skipped() {
    let data = snapshot_tempdir();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("s"), b"x").unwrap();
    std::os::unix::fs::symlink(outside.path(), data.path().join("runtimes")).unwrap();
    assert!(
        prune(
            data.path(),
            &[],
            "openai.codex",
            "c",
            &[],
            exclusion(data.path()).as_ref()
        )
        .is_some(),
        "a linked `runtimes` is skipped with the report"
    );
    assert_eq!(std::fs::read(outside.path().join("s")).unwrap(), b"x");

    let data = snapshot_tempdir();
    std::fs::create_dir_all(data.path().join("runtimes")).unwrap();
    std::fs::write(data.path().join("runtimes/snapshots"), b"x").unwrap();
    assert!(
        prune(
            data.path(),
            &[],
            "openai.codex",
            "c",
            &[],
            exclusion(data.path()).as_ref()
        )
        .is_some(),
        "a non-directory store is skipped with the report"
    );
    assert_eq!(
        std::fs::read(data.path().join("runtimes/snapshots")).unwrap(),
        b"x"
    );
}

#[test]
fn links_inside_a_pruned_snapshot_are_removed_as_links_without_following_them() {
    let data = snapshot_tempdir();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("target.txt");
    std::fs::write(&target, b"target-bytes").unwrap();
    let target_mode = mode(&target);
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let current = kept_copy(data.path(), &digest(1));
    let previous = kept_copy(data.path(), &digest(7));
    // A victim snapshot holding a link to the outside target ...
    let victim = kept_copy(data.path(), &digest(2));
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&target, victim.join("evil")).unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o500)).unwrap();
    // ... and a victim entry that IS a link.
    std::os::unix::fs::symlink(&target, snapshots_dir(data.path()).join(digest(3))).unwrap();
    let records = [
        record("openai.codex", &digest(7), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(1), "2026-12-04T00:00:00Z"),
    ];
    let report = prune(
        data.path(),
        &records,
        "openai.codex",
        &digest(1),
        &[],
        exclusion(data.path()).as_ref(),
    );
    assert!(report.is_none(), "link removal is a clean pass");
    assert!(
        std::fs::symlink_metadata(&victim).is_err(),
        "the victim snapshot is gone"
    );
    assert!(
        std::fs::symlink_metadata(snapshots_dir(data.path()).join(digest(3))).is_err(),
        "the linked entry is gone"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"target-bytes",
        "the link target is unchanged"
    );
    assert_eq!(mode(&target), target_mode, "the target keeps its mode");
    assert!(current.join("bin/codex").exists(), "current is untouched");
    assert!(previous.join("bin/codex").exists(), "previous is untouched");
}

#[test]
fn a_half_removed_copy_never_stands_in_for_the_previous_one() {
    if running_as_root() {
        eprintln!("SKIP: privileged user bypasses file permissions");
        return; // ownership alone lets root unlink from a read-only folder
    }
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let old = kept_copy(data.path(), &digest(1));
    let previous = kept_copy(data.path(), &digest(2));
    kept_copy(data.path(), &digest(3));
    for (copy, secs) in [(&old, 1_700_000_000), (&previous, 1_700_000_010)] {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::open(copy).unwrap().set_modified(at).unwrap();
    }
    // Only the current copy is still referenced.
    let records = [record("openai.codex", &digest(3), "2026-12-04T00:00:00Z")];
    let store = snapshots_dir(data.path());
    {
        // The first pass empties the old copy but cannot remove its folder,
        // which leaves it writable with a fresh mtime.
        let _restore = RestoreStore { path: &store };
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(
            prune(
                data.path(),
                &records,
                "openai.codex",
                &digest(3),
                &[],
                exclusion(data.path()).as_ref()
            )
            .is_some()
        );
    }
    assert!(old.exists() && previous.join("bin/codex").exists());
    // The retry removes the husk and keeps the real previous copy.
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(3),
            &[],
            exclusion(data.path()).as_ref()
        )
        .is_none()
    );
    assert!(!old.exists(), "the half-removed copy goes on the retry");
    assert!(
        previous.join("bin/codex").exists(),
        "the real previous copy is kept, not the husk"
    );
}

#[test]
fn a_marked_copy_in_use_is_skipped_silently_and_goes_next_time() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let victim = kept_copy(data.path(), &digest(2));
    // A real copy's mark: which install it runs as.
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let exe_sha = "e".repeat(64);
    std::fs::write(
        victim.join(super::SNAPSHOT_MARK),
        serde_json::json!({
            "runtime": "openai.codex",
            "executable_sha256": exe_sha,
        })
        .to_string(),
    )
    .unwrap();
    let install = format!("host-{exe_sha}");
    let records = [record("openai.codex", &digest(1), "2026-12-04T00:00:00Z")];
    // A turn still runs from the victim: the pass skips it silently, with
    // no report.
    let _turn = wefton_host_state::run_locks::take_shared(
        data.path(),
        &wefton_host_state::run_locks::run_key("openai.codex", &install),
        std::time::Duration::from_secs(0),
    )
    .unwrap();
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none(),
        "a busy victim is skipped silently"
    );
    assert!(victim.join("bin/codex").exists(), "the copy in use stays");
    drop(_turn);
    // The turn ends: the next pass removes it.
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none()
    );
    assert!(!victim.exists(), "the freed copy goes next time");
}

/// A turn runs from a snapshot copy (another thread holding the marked
/// install's shared lock on its own open file) while a prune comes: the
/// pass skips the victim silently. The turn ends; the next pass removes
/// the copy. Cross-process kill coverage lives in `run_locks_real`.
#[cfg(target_os = "linux")]
#[test]
fn a_copy_in_use_is_skipped_silently_and_goes_next_time() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let victim = kept_copy(data.path(), &digest(2));
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let exe_sha = "e".repeat(64);
    std::fs::write(
        victim.join(super::SNAPSHOT_MARK),
        serde_json::json!({
            "runtime": "openai.codex",
            "executable_sha256": exe_sha,
        })
        .to_string(),
    )
    .unwrap();
    let install = format!("host-{exe_sha}");
    let key = wefton_host_state::run_locks::run_key("openai.codex", &install);
    let records = [record("openai.codex", &digest(1), "2026-12-04T00:00:00Z")];
    // The turn holds the install on its own open file, like a host holds
    // it across the wait for its child.
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
    let holder_data = data.path().to_path_buf();
    let holder_key = key.clone();
    let holder = std::thread::spawn(move || {
        let _turn = wefton_host_state::run_locks::take_shared(
            &holder_data,
            &holder_key,
            std::time::Duration::from_secs(0),
        )
        .unwrap();
        held_tx.send(()).unwrap();
        drop_rx.recv().unwrap();
    });
    held_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap();
    assert!(
        wefton_host_state::run_locks::take_exclusive(data.path(), &key).is_err(),
        "the turn holds the install"
    );
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none(),
        "a busy victim is skipped silently"
    );
    assert!(victim.join("bin/codex").exists(), "the copy in use stays");
    // The turn ends: the next pass removes the copy.
    drop_tx.send(()).unwrap();
    holder.join().unwrap();
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none()
    );
    assert!(!victim.exists(), "the freed copy goes next time");
}

/// The same for a copy without a mark: it may still run, but names no
/// install, so the pass holds the whole file exclusive instead. While any
/// install is held the unmarked victim stays; freed, it goes next time.
#[cfg(target_os = "linux")]
#[test]
fn an_unmarked_copy_in_use_is_skipped_silently_and_goes_next_time() {
    let data = snapshot_tempdir();
    let digest = |n: u8| format!("{n:x}").repeat(64);
    let victim = kept_copy(data.path(), &digest(2));
    assert!(
        !victim.join(super::SNAPSHOT_MARK).exists(),
        "the victim carries no mark"
    );
    // Two records, so the fallback keeper (newest copy when no previous
    // is named) stays out of this: the victim's fate is the lock's alone.
    let records = [
        record("openai.codex", &digest(7), "2026-12-03T00:00:00Z"),
        record("openai.codex", &digest(1), "2026-12-04T00:00:00Z"),
    ];
    // Some install is in use: the whole-file hold cannot be had.
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
    let holder_data = data.path().to_path_buf();
    let holder = std::thread::spawn(move || {
        let _turn = wefton_host_state::run_locks::take_shared(
            &holder_data,
            &wefton_host_state::run_locks::run_key("openai.codex", "host-busy"),
            std::time::Duration::from_secs(0),
        )
        .unwrap();
        held_tx.send(()).unwrap();
        drop_rx.recv().unwrap();
    });
    held_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap();
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none(),
        "a busy victim is skipped silently"
    );
    assert!(victim.join("bin/codex").exists(), "the copy in use stays");
    // The turn ends: the next pass removes the copy.
    drop_tx.send(()).unwrap();
    holder.join().unwrap();
    assert!(
        prune(
            data.path(),
            &records,
            "openai.codex",
            &digest(1),
            &[],
            exclusion(data.path()).as_ref(),
        )
        .is_none()
    );
    assert!(!victim.exists(), "the freed copy goes next time");
}

/// Replacing a damaged unmarked copy takes the planned install exclusive:
/// while it is held the take refuses instead of removing a copy in use;
/// freed, the take replaces the copy (marked again) and runs from it.
#[cfg(target_os = "linux")]
#[test]
fn replacing_a_damaged_unmarked_copy_refuses_while_its_install_is_held() {
    use std::os::unix::fs::PermissionsExt;
    let vendor = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    install(vendor.path());
    let closure = verified_closure(vendor.path());
    let snapshot = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .unwrap();
    let copy = snapshots_dir(data.path()).join(&snapshot.digest);
    drop(snapshot);
    // Unmarked and damaged, as a pre-mark copy with rewritten bytes.
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_file(copy.join(super::SNAPSHOT_MARK)).unwrap();
    let exe = copy.join("bin/codex");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&exe, b"#!/bin/sh\necho damaged\n").unwrap();
    let install =
        wefton_host_state::run_locks::install_for_digest(&sha(EXE)).expect("the planned digest");
    // The install is in use: the take refuses, the copy stays.
    let held = wefton_host_state::run_locks::take_shared(
        data.path(),
        &wefton_host_state::run_locks::run_key("openai.codex", &install),
        std::time::Duration::from_secs(0),
    )
    .unwrap();
    assert!(
        take(
            data.path(),
            "openai.codex",
            "bin/codex",
            &closure,
            exclusion(data.path()).as_ref(),
        )
        .is_err(),
        "the take refuses while the install is held"
    );
    assert!(exe.exists(), "a copy in use is never removed");
    // Freed: the take replaces the damaged copy and runs from the new one.
    drop(held);
    let again = take(
        data.path(),
        "openai.codex",
        "bin/codex",
        &closure,
        exclusion(data.path()).as_ref(),
    )
    .expect("the freed take replaces the copy");
    assert_eq!(again.digest, snapshot_digest(data.path()));
    assert!(copy.join(super::SNAPSHOT_MARK).exists());
    again.closure.recheck().unwrap();
}

/// The digest of the one copy under the store (this test's takes all land
/// on the same digest).
#[cfg(target_os = "linux")]
fn snapshot_digest(data: &Path) -> String {
    let mut digests: Vec<String> = std::fs::read_dir(snapshots_dir(data))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with(".staging-"))
        .collect();
    assert_eq!(digests.len(), 1, "exactly one copy: {digests:?}");
    digests.pop().unwrap()
}
