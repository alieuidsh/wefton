use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wefton_state_ports::filesystem::{AcquisitionRequest, EntryStat, FilesystemPort, PinnedEntry};

use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_rules::iso_policy::DataMount;
use wefton_isolation_rules::mount_plan::{
    MountAccess, MountPlan, check_ref_host_path, ref_mount_target, validate_data_mounts,
    validate_mount_approved,
};

fn compute_mounts(p: &EffectivePolicy, role: &str) -> Result<Vec<MountPlan>, WeftonError> {
    let host = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &[],
        data_dir: "/wefton-data",
        login_dirs: &[],
        host_login_dir: None,
    };
    wefton_isolation_rules::mount_plan::compute_mounts(p, role, &host).map(|mounts| {
        mounts
            .into_iter()
            .filter(|m| !m.target.starts_with("/host"))
            .collect()
    })
}

const F: ErrorCode = ErrorCode::Forbidden;
const I: ErrorCode = ErrorCode::InvalidInput;
const MO: Option<&str> = Some("mount_outside_approved");
const RP: Option<&str> = Some("ref_path_refused");
const DP: Option<&str> = Some("data_mount_protected");
const UN: Option<&str> = Some("data_mount_unreadable");

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: String::new(),
        user_identity: String::new(),
        data_dir_identity: String::new(),
        project_id: None,
    }
}

#[rustfmt::skip]
fn policy(role: &str, access: &str, roots: &[&str], refs: &[&str]) -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: String::new(),
        schema_version: 1,
        request_id: String::new(),
        scope: scope(),
        reason_code: String::new(),
        actor_ref: String::new(),
        authorization_revision: 0,
        policy_revision: 0,
        role: role.to_string(),
        work_access: access.to_string(),
        approved_root_identities: strings(roots),
        reference_roots: strings(refs),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "state-1".to_string(),
        version_evidence: None, sign_in_store_access_ref: String::new(),
        install_identity: String::new(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::Full,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn mount(source: &str) -> MountPlan {
    MountPlan {
        source: source.to_string(),
        target: "/work".to_string(),
        access: MountAccess::ReadOnly,
        alias: None,
    }
}

fn refusal<T>(result: Result<T, WeftonError>) -> WeftonError {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(err) => err,
    }
}

fn ok<T>(result: Result<T, WeftonError>) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("unexpected refusal: {}", err.message),
    }
}

fn json_text(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) => Some(text.clone()),
        _ => None,
    }
}

fn detail(err: &WeftonError, key: &str) -> Option<String> {
    err.details.get(key).and_then(json_text)
}

#[rustfmt::skip]
struct FakeFs { real_of: BTreeMap<String, PathBuf>, readable: BTreeSet<String>, deny: BTreeSet<String> }
#[rustfmt::skip]
impl FakeFs {
    fn new() -> Self { Self { real_of: BTreeMap::new(), readable: BTreeSet::new(), deny: BTreeSet::new() } }
    fn dir(&mut self, host: &str, canonical: Option<&str>) {
        let real = PathBuf::from(canonical.unwrap_or(host));
        self.real_of.insert(host.into(), real.clone());
        self.readable.insert(real.to_string_lossy().into_owned());
    }
    fn missing(&mut self, host: &str) { self.deny.insert(host.into()); }
    fn file(&mut self, host: &str) { self.real_of.insert(host.into(), PathBuf::from(host)); }
    fn deny_resolve(&mut self, host: &str) { self.deny.insert(host.into()); }
}
#[rustfmt::skip]
impl FilesystemPort for FakeFs {
    fn allocate_disposable_copy(&self, _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> { panic!("unused in this test") }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        let key = path.to_string_lossy();
        if self.deny.contains(key.as_ref()) { return Err(WeftonError { code: I, message: "fake".into(), details: BTreeMap::new() }); }
        self.real_of.get(key.as_ref()).cloned().ok_or(WeftonError { code: I, message: "fake".into(), details: BTreeMap::new() })
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        Ok(self.readable.contains(path.to_string_lossy().as_ref()))
    }
    fn checked_path(&self, _path: &Path, _allow_missing: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        panic!("unused in this test")
    }
    fn acquire(&self, _request: &AcquisitionRequest) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        panic!("unused in this test")
    }
}
#[rustfmt::skip]
fn vdm(p: &EffectivePolicy, mounts: &[DataMount], protected: &[String], env_dir: Option<&str>, fs: &FakeFs) -> Result<Vec<DataMount>, WeftonError> {
    validate_data_mounts(p, mounts, protected, env_dir, fs)
}
fn host_path(tag: &str) -> String {
    format!("/wefton-fake/{tag}")
}
fn entry(name: &str, host: &Path) -> DataMount {
    DataMount {
        name: name.to_string(),
        host: host.to_string_lossy().into_owned(),
        agents: None,
    }
}

#[test]
fn i10_ref_mount_target_is_ref_alias() {
    assert_eq!(ref_mount_target("a"), "/ref/a");
    assert_eq!(ref_mount_target("b.c-d_e"), "/ref/b.c-d_e");
}

#[test]
fn i8_compute_mounts_worker_work_is_read_write() {
    let p = policy("worker", "rw", &["/srv/wt/eng"], &[]);
    let m = ok(compute_mounts(&p, "worker"));
    assert_eq!(
        (m.len(), m[0].source.as_str(), m[0].target.as_str()),
        (1, "/srv/wt/eng", "/work")
    );
    assert!(matches!(m[0].access, MountAccess::ReadWrite));
    assert!(m[0].alias.is_none());
}

#[test]
fn i8_compute_mounts_reviewer_work_is_read_only() {
    let p = policy("reviewer", "ro", &["/srv/wt/eng"], &[]);
    let m = ok(compute_mounts(&p, "reviewer"));
    assert_eq!((m.len(), m[0].target.as_str()), (1, "/work"));
    assert!(matches!(m[0].access, MountAccess::ReadOnly));
}

#[test]
fn read_only_roles_cannot_claim_writable_worktree() {
    for role in ["reviewer", "researcher", "dispatcher"] {
        let p = policy(role, "rw", &["/srv/wt/eng"], &[]);
        assert_eq!(refusal(compute_mounts(&p, role)).code, ErrorCode::Forbidden);
    }
}

#[test]
fn reviewer_roots_alone_do_not_authorize_writable_mounts() {
    let mut p = policy("reviewer", "rw", &["/review/copy"], &[]);
    p.review_roots = vec!["/review/copy".into(), "/review/scratch".into()];
    assert_eq!(
        refusal(compute_mounts(&p, "reviewer")).code,
        ErrorCode::Forbidden
    );
    p.review_roots[0] = "/worker/tree".into();
    assert_eq!(
        refusal(compute_mounts(&p, "reviewer")).code,
        ErrorCode::Forbidden
    );
}

#[test]
fn i8_compute_mounts_worker_without_grant_is_read_only() {
    let p = policy("worker", "ro", &["/srv/wt/eng"], &[]);
    let m = ok(compute_mounts(&p, "worker"));
    assert_eq!(m[0].target, "/work");
    assert!(matches!(m[0].access, MountAccess::ReadOnly));
}

#[test]
fn i8_compute_mounts_leader_refused() {
    let p = policy("leader", "rw", &["/srv/wt/eng"], &[]);
    let err = refusal(compute_mounts(&p, "leader"));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err).as_deref(), Some("leader_identity_only"));
}

#[test]
fn i8_compute_mounts_unknown_role_refused() {
    let p = policy("intern", "rw", &["/srv/wt/eng"], &[]);
    let err = refusal(compute_mounts(&p, "intern"));
    assert_eq!(err.code, I);
}

#[test]
fn i10_compute_mounts_references_are_read_only_aliased() {
    for role in ["worker", "reviewer"] {
        let refs = ["/srv/refs/lib", "/srv/refs/other/lib"];
        let access = if role == "reviewer" { "ro" } else { "rw" };
        let p = policy(role, access, &["/srv/wt/eng", "/srv/refs"], &refs);
        let mounts = ok(compute_mounts(&p, role));
        let refs: Vec<&MountPlan> = mounts
            .iter()
            .filter(|m| m.target.starts_with("/ref/"))
            .collect();
        assert_eq!(refs.len(), 2);
        assert!(
            refs.iter()
                .all(|m| matches!(m.access, MountAccess::ReadOnly) && m.alias.is_some())
        );
        assert!(
            mounts
                .iter()
                .filter(|m| m.target != "/work")
                .all(|m| matches!(m.access, MountAccess::ReadOnly))
        );
        assert_eq!(refs[0].target, "/ref/lib");
        assert_eq!(refs[1].target, "/ref/lib.2");
        assert_eq!(refs[1].alias.as_deref(), Some("lib.2"));
    }
}

#[test]
fn i9_mount_inside_approved_root_ok() {
    let roots = strings(&["/srv/Trees"]);
    assert_eq!(
        validate_mount_approved(&mount("/srv/Trees/Feature-A/sub"), &roots),
        Ok(())
    );
    assert_eq!(
        validate_mount_approved(&mount("/srv/Trees"), &roots),
        Ok(())
    );
    assert_eq!(
        validate_mount_approved(&mount("/srv/Trees/Feature-A/"), &roots),
        Ok(())
    );
}

#[test]
fn i9_prefix_sibling_of_approved_root_is_refused() {
    let roots = strings(&["/srv/Work"]);
    let err = refusal(validate_mount_approved(&mount("/srv/Work-evil/wt"), &roots));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err).as_deref(), MO);
}

#[test]
fn i9_mount_dotdot_escape_is_refused() {
    let roots = strings(&["/srv/Trees"]);
    let err = refusal(validate_mount_approved(
        &mount("/srv/Trees/Feature-A/../../Other"),
        &roots,
    ));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err).as_deref(), MO);
}

#[test]
fn i9_refusal_names_folder_only() {
    let roots = strings(&["/srv/Trees"]);
    let err = refusal(validate_mount_approved(
        &mount("/srv/Secret Place/deep/plain"),
        &roots,
    ));
    assert_eq!(err.code, F);
    assert!(err.message.contains("mount_outside_approved"));
    assert!(err.message.contains("\"plain\""));
    assert!(!err.message.contains("Secret Place"));
    assert!(
        err.details
            .values()
            .all(|v| !format!("{v:?}").contains("Secret Place"))
    );
}

#[test]
fn i9_empty_approved_set_refuses_everything() {
    let err = refusal(validate_mount_approved(
        &mount("/srv/Trees/Feature-A"),
        &strings(&[]),
    ));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err).as_deref(), MO);
}

#[test]
fn i9_filesystem_root_approves_nothing() {
    let err = refusal(validate_mount_approved(&mount("/x/wt"), &strings(&["/"])));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err).as_deref(), MO);
}

#[test]
fn i9_mount_case_variant_follows_platform() {
    let roots = strings(&["/srv/Trees"]);
    let result = validate_mount_approved(&mount("/srv/trees/feature-a"), &roots);
    if cfg!(windows) {
        assert_eq!(result, Ok(()));
    } else {
        let err = refusal(result);
        assert_eq!(err.code, F);
        assert_eq!(reason_of(&err).as_deref(), MO);
    }
}

#[test]
fn i10_ref_path_inside_root_ok() {
    let roots = strings(&["/wt"]);
    assert_eq!(check_ref_host_path(Path::new("/wt/game"), &roots), Ok(()));
}

#[test]
fn i10_ref_path_outside_root_refused() {
    let roots = strings(&["/wt"]);
    let err = refusal(check_ref_host_path(Path::new("/other/game"), &roots));
    assert_eq!(err.code, I);
    assert_eq!(reason_of(&err).as_deref(), RP);
}

#[test]
fn i10_ref_path_dotdot_escape_refused() {
    let roots = strings(&["/wt"]);
    let err = refusal(check_ref_host_path(Path::new("/wt/../etc"), &roots));
    assert_eq!(err.code, I);
    assert_eq!(reason_of(&err).as_deref(), RP);
}

#[test]
fn i10_ref_path_relative_refused() {
    let roots = strings(&["/wt"]);
    let err = refusal(check_ref_host_path(Path::new("relative/path"), &roots));
    assert_eq!(err.code, I);
    assert_eq!(reason_of(&err).as_deref(), RP);
}

#[test]
fn i10_ref_path_git_dir_refused() {
    let roots = strings(&["/repo"]);
    let err = refusal(check_ref_host_path(Path::new("/repo/.git"), &roots));
    assert_eq!(err.code, I);
    assert_eq!(reason_of(&err).as_deref(), RP);
}

#[test]
fn i10_ref_path_colon_refused() {
    let roots = strings(&["/x"]);
    let err = refusal(check_ref_host_path(Path::new("/x/a:rw"), &roots));
    assert_eq!(err.code, I);
    assert_eq!(reason_of(&err).as_deref(), RP);
}

#[test]
fn i11_data_mount_equal_to_protected_path_refused() {
    let host = host_path("a21");
    let mut fs = FakeFs::new();
    fs.dir(&host, None);
    let p = policy("worker", "rw", &[], &[]);
    let err = refusal(vdm(
        &p,
        &[entry("raw", Path::new(&host))],
        std::slice::from_ref(&host),
        None,
        &fs,
    ));
    assert_eq!(err.code, F);
    assert_eq!(reason_of(&err), DP.map(str::to_string));
    assert_eq!(detail(&err, "name").as_deref(), Some("raw"));
}

fn reason_of(err: &WeftonError) -> Option<String> {
    detail(err, "reason")
}

#[test]
#[rustfmt::skip]
fn i11_data_mount_inside_protected_path_refused() {
    let repo = host_path("a22-repo");
    let nested = format!("{repo}/nested");
    let mut fs = FakeFs::new(); fs.dir(&repo, None); fs.dir(&nested, None);
    let p = policy("worker", "rw", &[], &[]);
    let err = refusal(vdm(&p, &[entry("raw", Path::new(&nested))], std::slice::from_ref(&repo), None, &fs));
    assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), DP);
}

#[test]
#[rustfmt::skip]
fn i11_data_mount_containing_protected_path_refused() {
    let root = host_path("a23");
    let state = format!("{root}/state");
    let mut fs = FakeFs::new(); fs.dir(&root, None); fs.dir(&state, None);
    let p = policy("worker", "rw", &[], &[]);
    let err = refusal(vdm(&p, &[entry("raw", Path::new(&root))], &[state], None, &fs));
    assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), DP);
}

#[test]
#[rustfmt::skip]
fn i11_data_mount_env_dir_collision_refused() {
    let host = host_path("a24");
    let mut fs = FakeFs::new(); fs.dir(&host, None);
    let p = policy("worker", "rw", &[], &[]);
    let err = refusal(vdm(&p, &[entry("raw", Path::new(&host))], &[], Some("/data/raw"), &fs));
    assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), Some("data_mount_collision")); assert_eq!(detail(&err, "name").as_deref(), Some("raw"));
}

#[test]
#[rustfmt::skip]
fn i11_data_mount_missing_or_file_unreadable() {
    let missing = host_path("a25-missing");
    let file = host_path("a25-file");
    let mut fs = FakeFs::new(); fs.missing(&missing); fs.file(&file);
    let p = policy("worker", "rw", &[], &[]);
    for host in [&missing, &file] {
        let err = refusal(vdm(&p, &[entry("raw", Path::new(host))], &[], None, &fs));
        assert_eq!(err.code, I); assert_eq!(reason_of(&err), UN.map(str::to_string)); assert_eq!(detail(&err, "name").as_deref(), Some("raw"));
    }
}

#[test]
#[rustfmt::skip]
fn i11_valid_data_mount_returned_with_canonical_host() {
    let host = host_path("a26");
    let canonical = format!("{host}-canonical");
    let elsewhere = format!("{host}-elsewhere");
    let mut fs = FakeFs::new(); fs.dir(&host, Some(&canonical));
    let p = policy("worker", "rw", &[], &[]);
    let out = ok(vdm(&p, &[entry("raw", Path::new(&host))], &[elsewhere], None, &fs));
    assert_eq!(out.len(), 1); assert_eq!(out[0].name, "raw"); assert_eq!(out[0].host, canonical);
}

#[rustfmt::skip]
mod edge {
    use super::*;

    #[test]
    fn edge_f1_ref_alias_open_cases() {
        assert_eq!(ref_mount_target(""), "/ref/");
        assert_eq!(ref_mount_target(" "), "/ref/ ");
        assert_eq!(ref_mount_target("别名"), "/ref/别名");
    }

    #[test]
    fn edge_f2_role_cases() {
        for role in ["", " ", "工人"] { let p = policy(role, "rw", &["/srv/wt/eng"], &[]); let err = refusal(compute_mounts(&p, role)); assert_eq!(err.code, I); }
    }

    #[test]
    fn edge_f3_compute_mounts_policy_cases() {
        let p = policy("worker", "rw", &[""], &[]);
        let err = refusal(compute_mounts(&p, "worker")); assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), MO);
        let p = policy("worker", "rw", &[], &[]);
        let err = refusal(compute_mounts(&p, "worker")); assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), MO);
        let p = policy("worker", "rw", &["/srv/wt/eng"], &[" "]);
        let err = refusal(compute_mounts(&p, "worker")); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), RP);
        for access in ["xx", "rw\u{e9}"] { let p = policy("worker", access, &["/srv/wt/eng"], &[]); let err = refusal(compute_mounts(&p, "worker")); assert_eq!(err.code, I); }
        let p = policy("worker", "rw", &["/srv/工作/eng"], &[]);
        assert_eq!(ok(compute_mounts(&p, "worker"))[0].source, "/srv/工作/eng");
    }

    #[test]
    fn edge_f4_mount_source_cases() {
        let roots = strings(&["/srv/Trees"]);
        for source in ["", "   "] { let err = refusal(validate_mount_approved(&mount(source), &roots)); assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), MO); }
        assert_eq!(validate_mount_approved(&mount("/srv/Trees/功能/a"), &roots), Ok(()));
        assert_eq!(validate_mount_approved(&mount("/srv//Trees///Feature-A"), &roots), Ok(()));
    }

    #[test]
    fn edge_f5_approved_roots_cases() {
        let source = mount("/srv/Trees/a");
        for root in ["", "  "] { let err = refusal(validate_mount_approved(&source, &strings(&[root]))); assert_eq!(err.code, F); assert_eq!(reason_of(&err).as_deref(), MO); }
        assert_eq!(validate_mount_approved(&source, &strings(&["/srv/Trees"])), Ok(()));
        assert_eq!(validate_mount_approved(&mount("/srv/工作/wt"), &strings(&["/srv/工作"])), Ok(()));
        assert_eq!(validate_mount_approved(&source, &strings(&["/srv/Trees", "/srv/Trees"])), Ok(()));
    }

    #[test]
    fn edge_f6_data_policy_unused_ok() {
        let host = host_path("f6");
        let mut fs = FakeFs::new();
        fs.dir(&host, None);
        for role in ["worker", "reviewer", "intern"] {
            let p = policy(role, "rw", &[], &[]);
            let out = ok(vdm(&p, &[entry("raw", Path::new(&host))], &[], None, &fs));
            assert_eq!(out[0].host, host);
        }
    }

    #[test]
    #[rustfmt::skip]
    fn edge_f7_data_mounts_cases() {
        let host = host_path("f7");
        let mut fs = FakeFs::new(); fs.dir(&host, None);
        let p = policy("worker", "rw", &[], &[]);
        for bad in ["", "   "] { let err = refusal(vdm(&p, &[entry("bad", Path::new(bad))], &[], None, &fs)); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), UN); }
        assert!(ok(vdm(&p, &[], &[], None, &fs)).is_empty());
        assert_eq!(ok(vdm(&p, &[entry("原始", Path::new(&host))], &[], None, &fs))[0].name, "原始");
        let out = ok(vdm(&p, &[entry("a", Path::new(&host)), entry("b", Path::new(&host))], &[], None, &fs));
        assert_eq!((out.len(), out[1].name.as_str()), (2, "b"));
    }

    #[test]
    #[rustfmt::skip]
    fn edge_f_fs_real_path_err() {
        let host = host_path("a26"); let canonical = format!("{host}-canonical"); let elsewhere = format!("{host}-elsewhere");
        let mut fs = FakeFs::new(); fs.dir(&host, Some(&canonical)); fs.readable.insert(host.clone()); fs.deny_resolve(&host);
        let p = policy("worker", "rw", &[], &[]);
        let err = refusal(vdm(&p, &[entry("raw", Path::new(&host))], &[elsewhere], None, &fs));
        assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), UN); assert_eq!(detail(&err, "name").as_deref(), Some("raw"));
    }

    #[test]
    fn edge_f8_protected_cases() {
        let host = host_path("f8");
        let elsewhere = format!("{host}-elsewhere");
        let mut fs = FakeFs::new();
        fs.dir(&host, None);
        let p = policy("worker", "rw", &[], &[]);
        let cases = [vec![String::new()], Vec::new(), vec!["   ".to_string()], vec![elsewhere.clone()]];
        for protected in cases { assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&host))], &protected, None, &fs)).len(), 1); }
        let dup = vec![elsewhere.clone(), elsewhere];
        assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&host))], &dup, None, &fs)).len(), 1);
        let cjk = "/wefton-fake/f8-数据";
        fs.dir(cjk, None);
        let err = refusal(vdm(&p, &[entry("raw", Path::new(cjk))], &[cjk.into()], None, &fs));
        assert_eq!(err.code, F);
        assert_eq!(reason_of(&err).as_deref(), DP);
    }

    #[test]
    fn edge_f9_env_dir_cases() {
        let host = host_path("f9");
        let mut fs = FakeFs::new();
        fs.dir(&host, None);
        let p = policy("worker", "rw", &[], &[]);
        for env in [Some(""), Some("   "), None, Some("/data/other"), Some("/data/原")] {
            assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&host))], &[], env, &fs))[0].name, "raw");
        }
        assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&host))], &[], Some("/work/env"), &fs))[0].name, "raw");
    }

    #[test]
    fn edge_f10_ref_host_cases() {
        let roots = strings(&["/wt"]);
        for bad in ["", "   "] { let err = refusal(check_ref_host_path(Path::new(bad), &roots)); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), RP); }
        let err = refusal(check_ref_host_path(Path::new("/"), &roots)); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), RP);
        assert_eq!(check_ref_host_path(Path::new("/wt/游戏"), &roots), Ok(()));
        assert_eq!(check_ref_host_path(Path::new("/wt//game"), &roots), Ok(()));
    }

    #[test]
    fn edge_f11_ref_roots_cases() {
        let host = Path::new("/wt/game");
        for roots in [strings(&[""]), strings(&["  "]), strings(&[])] { let err = refusal(check_ref_host_path(host, &roots)); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), RP); }
        for roots in [strings(&["/"]), strings(&["/other"])] { let err = refusal(check_ref_host_path(host, &roots)); assert_eq!(err.code, I); assert_eq!(reason_of(&err).as_deref(), RP); }
        assert_eq!(check_ref_host_path(Path::new("/工作/game"), &strings(&["/工作"])), Ok(()));
        assert_eq!(check_ref_host_path(host, &strings(&["/wt", "/wt"])), Ok(()));
        assert_eq!(check_ref_host_path(host, &strings(&["/wt"])), Ok(()));
    }
}

#[test]
#[rustfmt::skip]
fn edge_controls_single_property_pairs() {
    assert_eq!(validate_mount_approved(&mount("/srv/Work/wt"), &strings(&["/srv/Work"])), Ok(()));
    assert_eq!(validate_mount_approved(&mount("/srv/Trees/Feature-A"), &strings(&["/srv/Trees"])), Ok(()));
    assert_eq!(validate_mount_approved(&mount("/x/wt"), &strings(&["/x"])), Ok(()));
    assert_eq!(check_ref_host_path(Path::new("/repo/game"), &strings(&["/repo"])), Ok(()));
    assert_eq!(check_ref_host_path(Path::new("/x/a"), &strings(&["/x"])), Ok(()));
    let root = host_path("ctrl-root");
    let outside = host_path("ctrl-outside");
    let nested = format!("{root}/repo/nested");
    let other = format!("{root}/other");
    let mut fs = FakeFs::new();
    for path in [&root, &nested, &other, &outside] { fs.dir(path, None); }
    let p = policy("worker", "rw", &[], &[]);
    assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&nested))], &[other], None, &fs))[0].name, "raw");
    assert_eq!(ok(vdm(&p, &[entry("raw", Path::new(&root))], std::slice::from_ref(&outside), None, &fs))[0].name, "raw");
}

#[test]
fn dg_audit_a9_reference_paths_are_protected() {
    let roots = vec!["/資料 dir".to_string()];
    for name in [
        "audit.jsonl",
        "audit.log",
        "audit-1-2.log",
        "audit-segments.json",
        "audit-segments",
        "audit-segments/audit-1-2.log",
    ] {
        let path = format!("/資料 dir/{name}");
        assert!(check_ref_host_path(Path::new(&path), &roots).is_err());
    }
}

#[test]
fn i10_refuses_both_audit_filenames() {
    let roots = strings(&["/repo"]);
    for name in [
        wefton_foundation::AUDIT_LOG_FILE,
        wefton_foundation::LEGACY_AUDIT_LOG_FILE,
    ] {
        let path = format!("/repo/{name}");
        assert!(check_ref_host_path(Path::new(&path), &roots).is_err());
    }
}

#[test]
fn masked_host_prefixes_strip_guest_prefix() {
    use wefton_isolation_rules::mount_plan::{HostMaskInputs, host_masks, masked_host_prefixes};
    let homes = vec!["/home/test".to_string()];
    let logins = vec!["/login".to_string()];
    let host = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data",
        login_dirs: &logins,
        host_login_dir: Some("/external"),
    };
    let mut expected: Vec<String> = host_masks(&host)
        .unwrap()
        .into_iter()
        .filter(|mount| {
            matches!(
                mount.access,
                MountAccess::MaskDirectory | MountAccess::MaskFile
            )
        })
        .filter_map(|mount| mount.target.strip_prefix("/host").map(str::to_owned))
        .collect();
    expected.sort();
    let mut prefixes = masked_host_prefixes(&host).unwrap();
    prefixes.sort();
    assert_eq!(prefixes, expected);
    assert!(
        prefixes.contains(&"/home/test/.ssh".to_string()),
        "home credential dirs are masked without the guest prefix"
    );
    assert!(
        prefixes.contains(&"/home/test/.cargo".to_string()),
        "host Cargo home is masked, including registry credentials"
    );
    assert!(
        prefixes.iter().all(|prefix| !prefix.starts_with("/host")),
        "no guest prefix leaks into the index masks"
    );
}

#[test]
fn external_login_dir_follows_the_backend_rule() {
    use wefton_isolation_rules::mount_plan::external_login_dir;
    assert_eq!(
        external_login_dir("/data/logins/ext/auth.json", "/data/agent-state/a1/codex"),
        Some("/data/logins/ext".to_string()),
        "an outside-state sign-in file masks its parent"
    );
    assert_eq!(
        external_login_dir(
            "/data/agent-state/a1/codex/auth.json",
            "/data/agent-state/a1/codex"
        ),
        None,
        "the agent state's own auth.json adds no external dir"
    );
    assert_eq!(
        external_login_dir("relative/auth.json", "/data/agent-state/a1/codex"),
        None,
        "a relative ref adds no external dir"
    );
    assert_eq!(
        external_login_dir("", "/data/agent-state/a1/codex"),
        None,
        "an empty ref adds no external dir"
    );
}

#[test]
fn host_masks_equal_compute_mounts_masks() {
    use wefton_isolation_rules::mount_plan::{HostMaskInputs, host_masks};
    let homes = vec!["/home/test".to_string()];
    let logins = vec!["/login".to_string()];
    let host = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data",
        login_dirs: &logins,
        host_login_dir: Some("/external"),
    };
    let expected = host_masks(&host).unwrap();
    for (role, access) in [("worker", "rw"), ("researcher", "ro")] {
        let p = policy(role, access, &["/worktree"], &[]);
        let masks: Vec<_> = wefton_isolation_rules::mount_plan::compute_mounts(&p, role, &host)
            .unwrap()
            .into_iter()
            .filter(|m| matches!(m.access, MountAccess::MaskFile | MountAccess::MaskDirectory))
            .collect();
        assert_eq!(masks, expected);
    }
}

#[test]
fn dispatcher_sees_only_its_pack_folder() {
    use wefton_isolation_rules::mount_plan::HostMaskInputs;
    let homes = vec!["/home/test".to_string()];
    let host = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data",
        login_dirs: &[],
        host_login_dir: None,
    };
    let pack = "/data/dispatch-packs/proj_1/agent_1";
    let p = policy("dispatcher", "ro", &[pack], &["/srv/refs/lib"]);
    let mounts = wefton_isolation_rules::mount_plan::compute_mounts(&p, "dispatcher", &host)
        .expect("dispatcher mounts");
    assert_eq!(mounts.len(), 1, "{mounts:?}");
    assert_eq!(
        (mounts[0].source.as_str(), mounts[0].target.as_str()),
        (pack, "/work")
    );
    assert!(matches!(mounts[0].access, MountAccess::ReadOnly));
    assert!(
        !mounts.iter().any(|m| m.target.starts_with("/host")),
        "no host view: {mounts:?}"
    );
}
