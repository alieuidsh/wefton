//! One shared fixture for Windows launch tests that must pass the
//! verified-endpoints gate: `agent spawn` and session/turn launch under Full
//! network refuse unless the runtime resolves with verified relay endpoints
//! (`spawn_preflight::windows_endpoints_verified`, `plan_lease`, and the
//! retained snapshot gate). The compiled floor's signed rows carry no
//! `egress_hosts`, so seeding the floor digest alone still refuses with
//! `signed_endpoints_missing`; this helper instead writes a `LocalVerified`
//! record whose npm registry signature really verifies, so the launch
//! resolves with the reviewed policy's Windows relay hosts.
//!
//! The signature comes from an ephemeral fixture key, never a production
//! key: debug children trust it through the existing
//! `WEFTON_TEST_NPM_FIXTURE` seam. Each call writes the shared key to
//! `<data_dir>/npm-fixture/key.spki`. The key is one per test process while
//! the directory lives inside the test's own data dir, so nothing outlives
//! the test (a process-lifetime temp dir would leak: statics are never
//! dropped). Tests that pin an egress REFUSAL (for example
//! `rt_policy_01_full_network_refused_for_unverifiable_local_record` or
//! `win_prod_path::windows_session_run_local_admission_grants_no_signed_egress`)
//! must NOT use this helper: they need an unverifiable record on purpose.
//!
//! The trust belongs to the data root, never to the test process: every
//! helper that starts a wefton child sets the seam explicitly to the
//! `npm-fixture` directory of the data root that child runs against
//! ([`apply_fixture_trust`] for `std::process::Command`,
//! [`fixture_trust_override`] for the Windows traced runner, which builds
//! its own environment block). A process-wide variable cannot carry it:
//! the default test harness runs a binary's tests as threads of one process,
//! so a variable set by one fixture is repointed by the next and, once that
//! sibling test ends, names a deleted directory; the child then trusts the
//! production keys alone and a Windows Full launch refuses
//! `verified_endpoints_missing`. Children the wefton child starts itself
//! (runner, session host) inherit the seam from it.
//!
//! One call seeds everything a launch needs (registry + admission + key),
//! so a future Windows launch test cannot miss a piece.
//!
//! The seed is the DEFAULT of the shared [`super::winlift_route::Fixture`]:
//! every fixture builds it, on every platform, so a launch test cannot forget
//! it. Tests that must see the refusal (or the empty ready inventory, like
//! the setup probe) opt out explicitly with
//! `Fixture::new_without_verified_endpoints`; their children get the seam
//! removed, so no trust leaks in from the outer environment either.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use wefton_contracts::runtime_list::admissions::LocalAdmission;
use wefton_contracts::runtime_list::verify::NpmKey;

pub(crate) mod signed;
use signed::{FIXTURE_DIR, FIXTURE_ENV, FIXTURE_KEY_ID, digest_hex, key_spki};
pub(crate) use signed::{RUNTIME, fixture_trust};

/// The data root a wefton argv names with `--data-dir`, if any.
pub(crate) fn data_dir_arg<S: AsRef<OsStr>>(args: &[S]) -> Option<&Path> {
    args.iter()
        .position(|arg| arg.as_ref() == "--data-dir")
        .and_then(|at| args.get(at + 1))
        .map(|dir| Path::new(dir.as_ref()))
}

/// The seam a child running against `data_dir` must see: `Some` names that
/// data root's own key directory (set it), `None` means remove the variable
/// so nothing is inherited from the test process.
pub(crate) fn fixture_trust_override(data_dir: Option<&Path>) -> (&'static str, Option<PathBuf>) {
    (FIXTURE_ENV, data_dir.and_then(fixture_trust))
}

/// Give a wefton child the fixture trust of the data root it runs against,
/// and only that: every test helper that starts a child calls this (after
/// any environment cleaning), so leader, worker, `--from` and maintenance
/// children all trust the same key their records were signed with, however
/// many sibling fixtures the test process holds or has already dropped.
pub(crate) fn apply_fixture_trust(command: &mut std::process::Command, data_dir: Option<&Path>) {
    match fixture_trust_override(data_dir) {
        (name, Some(dir)) => command.env(name, dir),
        (name, None) => command.env_remove(name),
    };
}

/// The npm key debug children trust for this fixture (beside the production
/// keys): the proof test below resolves against it in-process.
pub(crate) fn fixture_npm_key() -> NpmKey {
    NpmKey {
        key_id: FIXTURE_KEY_ID.into(),
        spki_der: key_spki(),
    }
}

/// Seed `data_dir` so a Windows Full launch of openai.codex resolves with
/// verified relay endpoints: a READY registry entry plus a `LocalVerified`
/// admission whose stored registry signature verifies. Also writes the
/// shared fixture key to `<data_dir>/npm-fixture/key.spki`, which every
/// child of this data root is pointed at ([`apply_fixture_trust`]); the
/// directory dies with the test's data dir. Nothing process-wide changes.
///
/// The seed also lays a real executable file whose digest the registry and
/// the admission record both carry: spawn verifies the admitted binary on
/// disk (not only the record), so a digest of nothing would refuse with
/// `runtime_binary_changed`. No test executes this file.
pub(crate) fn seed_verified_codex(data_dir: &Path) {
    let executable_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    let executable = data_dir
        .join("runtimes/codex-fixture")
        .join(executable_name);
    std::fs::create_dir_all(executable.parent().unwrap()).expect("fixture executable dir");
    std::fs::write(
        &executable,
        b"wefton verified endpoints fixture executable\n",
    )
    .expect("fixture executable");
    let executable = std::fs::canonicalize(&executable).expect("fixture executable path");
    signed::seed(
        data_dir,
        Some(&executable),
        digest_hex("wefton verified endpoints fixture executable\n"),
    );
}

#[test]
fn seeded_record_resolves_with_verified_evidence() {
    use wefton_contracts::runtime_list::resolve::{
        AdmissionKind, Target, resolve_launch, vendor_evidence_verifiable,
    };
    let root = tempfile::TempDir::new().unwrap();
    let data_dir = root.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    seed_verified_codex(&data_dir);
    // The trust the spawned children will see: the seam names this data
    // root's own directory holding the shared fixture key.
    let fixture_dir = fixture_trust(&data_dir).expect("the seeded data root has a fixture key");
    assert_eq!(fixture_dir, data_dir.join(FIXTURE_DIR));
    let records = seeded_records(&data_dir);
    assert_eq!(records.len(), 1);
    let record = &records[0];
    let keys = child_npm_keys(&fixture_dir);
    assert!(keys.contains(&fixture_npm_key()));
    assert!(vendor_evidence_verifiable(record, &keys));
    // And without the fixture key it names no verified artifact: the trust
    // comes only from the debug seam, never from the record's bare claim.
    assert!(!vendor_evidence_verifiable(
        record,
        &wefton_contracts::runtime_list::verify::production_npm_keys()
    ));
    let floor = wefton_contracts::runtime_list::production_floor().unwrap();
    let merged = wefton_contracts::runtime_list::merge::merge(&floor, None);
    let identity = resolve_launch(
        &merged,
        std::slice::from_ref(record),
        &keys,
        &record.data_dir_identity,
        record.machine_id.as_deref(),
        &Target {
            runtime_id: RUNTIME,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        &record.executable_sha256,
        &|_| true,
    )
    .expect("the fixture record resolves");
    assert_eq!(identity.admission, AdmissionKind::LocalVerified);
    assert!(identity.evidence_verifiable);
    assert_eq!(
        wefton_isolation_backends::win_egress::signed_endpoint_reference(&identity)
            .unwrap()
            .is_some(),
        cfg!(windows),
        "Windows resolves relay hosts, other platforms name none: {identity:?}"
    );
    #[cfg(windows)]
    assert_eq!(
        identity.egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
}

/// The admission records seeded into `data_dir`.
fn seeded_records(data_dir: &Path) -> Vec<LocalAdmission> {
    wefton_contracts::runtime_list::admissions::parse_admissions(
        &std::fs::read(data_dir.join("runtimes/local-admissions.json")).unwrap(),
    )
    .unwrap()
}

/// The npm keys a debug child trusts when it is handed `dir` as the seam:
/// the production keys plus `<dir>/key.spki` under the fixture key id, read
/// the way the product's `runtime_fetch::local_npm_fixture` reads it (a
/// missing file adds nothing).
fn child_npm_keys(dir: &Path) -> Vec<NpmKey> {
    let mut keys = wefton_contracts::runtime_list::verify::production_npm_keys();
    if let Ok(spki_der) = std::fs::read(dir.join("key.spki")) {
        keys.push(NpmKey {
            key_id: FIXTURE_KEY_ID.into(),
            spki_der,
        });
    }
    keys
}

/// The seam value a configured command hands its child: `Some(Some(dir))`
/// set, `Some(None)` removed, `None` left to inheritance.
fn handed_seam(command: &std::process::Command) -> Option<Option<PathBuf>> {
    command
        .get_envs()
        .find(|(name, _)| *name == OsStr::new(FIXTURE_ENV))
        .map(|(_, value)| value.map(PathBuf::from))
}

/// The default harness runs a test binary's tests as threads of ONE process,
/// so fixtures come and go beside each other. A child of a fixture must
/// still trust the key its own data root's record was signed with after a
/// sibling fixture was dropped (its data root deleted): this is the leader
/// then worker (`--from`) sequence of a launch test whose sibling ended in
/// between. When the trust rode on a process-wide variable, the second spawn
/// was handed the sibling's deleted directory, trusted the production keys
/// alone, and Windows Full refused `verified_endpoints_missing`; the check
/// below is platform-neutral, so Linux catches that class too.
#[test]
fn child_trust_outlives_a_dropped_sibling_fixture() {
    use super::winlift_route::Fixture;
    use wefton_contracts::runtime_list::resolve::vendor_evidence_verifiable;
    let kept = Fixture::new(false);
    let leader = {
        let mut command = wefton_testkit::command_from(&kept.binary);
        apply_fixture_trust(&mut command, Some(&kept.data_dir));
        handed_seam(&command)
    };
    let sibling = Fixture::new(false);
    let sibling_root = sibling.data_dir.clone();
    drop(sibling);
    assert!(!sibling_root.exists(), "the sibling's data root is deleted");
    let mut command = wefton_testkit::command_from(&kept.binary);
    apply_fixture_trust(&mut command, Some(&kept.data_dir));
    let worker = handed_seam(&command);
    assert_eq!(
        worker, leader,
        "every child of one data root gets one trust"
    );
    let Some(Some(handed)) = worker else {
        panic!("a seeded data root's child is handed the seam: {worker:?}");
    };
    assert!(
        handed.starts_with(&kept.data_dir),
        "the seam names the child's own data root: {}",
        handed.display()
    );
    let keys = child_npm_keys(&handed);
    for record in seeded_records(&kept.data_dir) {
        assert!(
            vendor_evidence_verifiable(&record, &keys),
            "the child verifies its data root's record under the key it is handed"
        );
    }
    // The argv route (the Windows traced runner and winlift_route's runners
    // read the data root from `--data-dir`) hands the same directory.
    let args = [
        "status".to_owned(),
        "--data-dir".to_owned(),
        kept.data_dir.to_string_lossy().into_owned(),
    ];
    assert_eq!(
        fixture_trust_override(data_dir_arg(&args)),
        (FIXTURE_ENV, Some(handed.clone()))
    );
    // An opted-out data root, or a child with no data root, gets the seam
    // removed: no trust leaks in from the test process environment.
    let bare = Fixture::new_without_verified_endpoints(false);
    let mut command = wefton_testkit::command_from(&bare.binary);
    apply_fixture_trust(&mut command, Some(&bare.data_dir));
    assert_eq!(handed_seam(&command), Some(None));
    let mut command = wefton_testkit::command_from(&bare.binary);
    apply_fixture_trust(&mut command, data_dir_arg(&["--version"]));
    assert_eq!(handed_seam(&command), Some(None));
}
