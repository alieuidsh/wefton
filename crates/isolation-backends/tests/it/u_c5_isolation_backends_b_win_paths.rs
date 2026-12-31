use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_paths::{
    GrantedAccess, LogicalAlias, NativePathGrant, canonicalize_native_path, check_escape,
    map_native_paths,
};

macro_rules! skip_non_windows {
    () => {
        if !cfg!(windows) {
            return;
        }
    };
}

struct Fixture(wefton_testkit::TempDir);

impl Fixture {
    fn new() -> Fixture {
        Fixture(wefton_testkit::TempDir::new("wefton-c5-win-paths"))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn text(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

fn blank_child(root: &Fixture) -> PathBuf {
    let blank = root.path().join("   ");
    assert!(if cfg!(windows) {
        blank.is_dir()
    } else {
        !blank.exists()
    });
    blank
}

fn cjk_child(root: &Fixture) -> PathBuf {
    let dir = root.path().join("專案");
    std::fs::create_dir(&dir).expect("cjk folder");
    dir
}

fn refusal_of(err: &WeftonError) -> (ErrorCode, String) {
    let reason = match err.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    };
    (err.code, reason)
}

fn denied() -> (ErrorCode, String) {
    (ErrorCode::Forbidden, "policy_denied".to_string())
}

fn invalid_input() -> (ErrorCode, String) {
    (ErrorCode::InvalidInput, "invalid_input".to_string())
}

fn io_failure() -> (ErrorCode, String) {
    (ErrorCode::IoError, "io_error".to_string())
}

fn one(text: &str) -> Vec<String> {
    vec![text.to_string()]
}
fn canon(path: &Path) -> PathBuf {
    canonicalize_native_path(path).expect("canonical path")
}

fn escape(canonical: &str, roots: &[&str]) -> Result<(), (ErrorCode, String)> {
    let roots: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
    check_escape(Path::new(canonical), &roots).map_err(|e| refusal_of(&e))
}

fn canonical_outcome(path: &Path) -> Result<PathBuf, (ErrorCode, String)> {
    canonicalize_native_path(path).map_err(|e| refusal_of(&e))
}

fn map_outcome(p: &EffectivePolicy) -> Result<Vec<NativePathGrant>, (ErrorCode, String)> {
    map_native_paths(p).map_err(|e| refusal_of(&e))
}

fn policy(
    role: &str,
    access: &str,
    approved: &[String],
    refs: &[String],
    git: &[String],
) -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "c5".to_string(),
        schema_version: 1,
        request_id: "c5-request".to_string(),
        scope: PlatformScope {
            os: "windows".to_string(),
            user_identity: "c5-user".to_string(),
            data_dir_identity: "c5-data".to_string(),
            project_id: None,
        },
        reason_code: "c5".to_string(),
        actor_ref: "c5-actor".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: role.to_string(),
        work_access: access.to_string(),
        approved_root_identities: approved.to_vec(),
        reference_roots: refs.to_vec(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: git.to_vec(),
        git_metadata_authority: None,
        state_identity: "c5-state".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "c5-sign-in".to_string(),
        install_identity: "c5-install".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn work(native_path: PathBuf, access: GrantedAccess) -> NativePathGrant {
    NativePathGrant {
        alias: LogicalAlias::Work,
        native_path,
        access,
    }
}

fn is_ref(grant: &NativePathGrant) -> bool {
    matches!(grant.alias, LogicalAlias::Ref(_))
}

#[test]
fn a1_check_escape_inside_root_ok() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\src\main.rs", &[r"C:\proj"]), Ok(()));
}
#[test]
fn a1_t5_case_alias_same_identity() {
    skip_non_windows!();
    assert_eq!(escape(r"c:\PROJ\Src\a.txt", &[r"C:\proj"]), Ok(()));
}
#[test]
fn a1_t5_spaces_cjk_root_ok() {
    skip_non_windows!();
    assert_eq!(
        escape(
            r"C:\Users\tester\專案 test\a.txt",
            &[r"C:\Users\tester\專案 test"]
        ),
        Ok(())
    );
}
#[test]
fn a1_check_escape_outside_root_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\other\a.txt", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn a1_check_escape_sibling_prefix_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj-evil\a.txt", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn a1_check_escape_parent_spelling_refused() {
    skip_non_windows!();
    assert_eq!(
        escape(r"C:\proj\..\other\a.txt", &[r"C:\proj"]),
        Err(denied())
    );
}
#[test]
fn a1_check_escape_unc_case_alias_ok() {
    skip_non_windows!();
    assert_eq!(
        escape(r"\\server\share\proj\a.txt", &[r"\\SERVER\Share\proj"]),
        Ok(())
    );
}
#[test]
fn a1_check_escape_unc_other_share_refused() {
    skip_non_windows!();
    assert_eq!(
        escape(r"\\server\share2\proj\a.txt", &[r"\\server\share\proj"]),
        Err(denied())
    );
}
#[test]
fn a1_t2_refusal_hides_private_path() {
    skip_non_windows!();
    let err = check_escape(
        Path::new(r"C:\Users\syntheticuser\secret\a.txt"),
        &[PathBuf::from(r"C:\proj")],
    )
    .expect_err("outside the root");
    assert_eq!(refusal_of(&err), denied());
    let shown = format!("{err:?} {}", err.message);
    assert!(!shown.contains("syntheticuser"));
    assert!(!shown.contains(r"C:\Users\syntheticuser\secret"));
}
#[test]
fn a1_t4_junction_escape_refused() {
    skip_non_windows!();
    let root = Fixture::new();
    let outside = Fixture::new();
    let link = root.path().join("link");
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .status()
        .expect("run mklink");
    assert!(made.success());
    std::fs::write(outside.path().join("f.txt"), b"c5").expect("outside file");
    let root_canon = canon(root.path());
    let outside_file =
        std::fs::canonicalize(outside.path().join("f.txt")).expect("outside file resolves");
    let resolved = canonicalize_native_path(&link.join("f.txt"));
    std::fs::remove_dir(&link).expect("remove the junction link only");
    let resolved = resolved.expect("the junction path resolves");
    assert_eq!(resolved, outside_file);
    assert!(!resolved.starts_with(&root_canon));
    let err = check_escape(&resolved, std::slice::from_ref(&root_canon))
        .expect_err("the junction escape is refused");
    assert_eq!(refusal_of(&err), denied());
    assert!(!format!("{err:?}").contains(&outside.text()));
}
#[test]
fn a1_canonicalize_long_path_prefix() {
    skip_non_windows!();
    let dir = Fixture::new();
    let long = PathBuf::from(format!(r"\\?\{}", dir.text()));
    assert_eq!(
        canonicalize_native_path(&long),
        Ok(std::fs::canonicalize(dir.path()).expect("plain path resolves"))
    );
}
#[test]
fn a1_canonicalize_case_alias() {
    skip_non_windows!();
    let dir = Fixture::new();
    let upper = PathBuf::from(dir.text().to_uppercase());
    assert_eq!(
        canonicalize_native_path(&upper),
        Ok(std::fs::canonicalize(dir.path()).expect("plain path resolves"))
    );
}
#[test]
fn a1_canonicalize_8dot3_alias() {
    skip_non_windows!();
    if !Path::new(r"C:\PROGRA~1").exists() {
        return;
    }
    let long = Path::new(r"C:\Program Files");
    let expected = std::fs::canonicalize(long).expect("long alias resolves");
    assert_eq!(
        canonicalize_native_path(Path::new(r"C:\PROGRA~1")),
        Ok(expected.clone())
    );
    assert_eq!(canonicalize_native_path(long), Ok(expected));
}
#[test]
fn a1_t1_worker_work_grant_writable() {
    let dir = Fixture::new();
    let spelling = dir.path().join(".").to_string_lossy().into_owned();
    let grants = map_native_paths(&policy("worker", "rw", &one(&spelling), &[], &[]))
        .expect("worker grants");
    assert_eq!(
        grants,
        vec![work(
            std::fs::canonicalize(dir.path()).expect("independent canonical path"),
            GrantedAccess::Writable
        )]
    );
}
#[test]
fn a1_t3_reviewer_work_grant_read_only() {
    let dir = Fixture::new();
    let refs = Fixture::new();
    let work_spelling = dir.path().join(".").to_string_lossy().into_owned();
    let ref_spelling = refs.path().join(".").to_string_lossy().into_owned();
    let grants = map_native_paths(&policy(
        "reviewer",
        "ro",
        &one(&work_spelling),
        &one(&ref_spelling),
        &[],
    ))
    .expect("reviewer grants");
    assert_eq!(grants.len(), 2);
    assert_eq!(
        grants[0],
        work(
            std::fs::canonicalize(dir.path()).expect("independent canonical work path"),
            GrantedAccess::ReadOnly
        )
    );
    assert!(is_ref(&grants[1]));
    assert_eq!(
        grants[1].native_path,
        std::fs::canonicalize(refs.path()).expect("independent canonical ref path")
    );
    assert_eq!(grants[1].access, GrantedAccess::ReadOnly);
}
#[test]
fn a1_git_metadata_roots_exact() {
    let root = Fixture::new();
    let git = Fixture::new();
    let work_spelling = root.path().join(".").to_string_lossy().into_owned();
    let git_spelling = git.path().join(".").to_string_lossy().into_owned();
    let grants = map_native_paths(&policy(
        "worker",
        "rw",
        &one(&work_spelling),
        &[],
        &one(&git_spelling),
    ))
    .expect("worker grants");
    let git_rows: Vec<&NativePathGrant> = grants
        .iter()
        .filter(|g| matches!(g.alias, LogicalAlias::GitMetadataRoot(_)))
        .collect();
    assert_eq!(git_rows.len(), 1);
    assert_eq!(
        git_rows[0].native_path,
        std::fs::canonicalize(git.path()).expect("independent canonical git path")
    );
    let parent = std::fs::canonicalize(git.path().parent().expect("fixture has a parent"))
        .expect("independent canonical parent path");
    assert!(grants.iter().all(|g| g.native_path != parent));
}

#[test]
fn edge_canonicalize_existing_dir_ok() {
    let dir = Fixture::new();
    assert_eq!(
        canonical_outcome(dir.path()),
        Ok(std::fs::canonicalize(dir.path()).expect("std canonical"))
    );
}
#[test]
fn edge_canonicalize_empty_path_io_error() {
    assert_eq!(canonical_outcome(Path::new("")), Err(io_failure()));
}
#[test]
fn edge_canonicalize_missing_path_io_error() {
    let dir = Fixture::new();
    let missing = dir.path().join("missing");
    assert_eq!(canonical_outcome(&missing), Err(io_failure()));
}
#[test]
fn edge_canonicalize_cjk_dir_ok() {
    let dir = Fixture::new();
    let cjk = cjk_child(&dir);
    assert_eq!(
        canon(&cjk),
        std::fs::canonicalize(&cjk).expect("std canonical")
    );
    assert!(canon(&cjk).ends_with("專案"));
}
#[test]
fn edge_check_escape_control_proj_file() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[r"C:\proj"]), Ok(()));
}
#[test]
fn edge_check_escape_empty_path_refused() {
    skip_non_windows!();
    assert_eq!(escape("", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn edge_check_escape_whitespace_path_refused() {
    skip_non_windows!();
    assert_eq!(escape("   ", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn edge_check_escape_other_drive_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"D:\proj\a.txt", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn edge_check_escape_cjk_directory_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\專案\a.txt", &[r"C:\proj"]), Err(denied()));
}
#[test]
fn edge_check_escape_empty_root_text_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[""]), Err(denied()));
}
#[test]
fn edge_check_escape_whitespace_root_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &["   "]), Err(denied()));
}
#[test]
fn edge_check_escape_empty_roots_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[]), Err(denied()));
}
#[test]
fn edge_check_escape_other_root_refused() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[r"C:\other"]), Err(denied()));
}
#[test]
fn edge_check_escape_second_root_ok() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[r"C:\other", r"C:\proj"]), Ok(()));
}
#[test]
fn edge_check_escape_cjk_root_ok() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\專案\a.txt", &[r"C:\專案"]), Ok(()));
}
#[test]
fn edge_check_escape_duplicate_roots_ok() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\a.txt", &[r"C:\proj", r"C:\proj"]), Ok(()));
}

#[test]
fn edge_map_approved_root_valid_ok() {
    let root = Fixture::new();
    let grants = map_native_paths(&policy("worker", "rw", &one(&root.text()), &[], &[]))
        .expect("worker grants");
    assert_eq!(
        grants,
        vec![work(canon(root.path()), GrantedAccess::Writable)]
    );
}
#[test]
fn edge_map_unlisted_role_values_refused() {
    let root = Fixture::new();
    for role in ["", " ", "unlisted-role", "未知"] {
        assert_eq!(
            map_outcome(&policy(role, "rw", &one(&root.text()), &[], &[])),
            Err(invalid_input())
        );
    }
}
#[test]
fn edge_map_unlisted_access_values_refused() {
    let root = Fixture::new();
    for access in ["", " ", "unlisted-access", "未知"] {
        assert_eq!(
            map_outcome(&policy("worker", access, &one(&root.text()), &[], &[])),
            Err(invalid_input())
        );
    }
}
#[test]
fn edge_map_empty_approved_text_refused() {
    assert_eq!(
        map_outcome(&policy("worker", "rw", &one(""), &[], &[])),
        Err(denied())
    );
}
#[test]
fn edge_map_no_approved_root_refused() {
    assert_eq!(
        map_outcome(&policy("worker", "rw", &[], &[], &[])),
        Err(denied())
    );
}
#[test]
fn edge_map_missing_approved_refused() {
    let root = Fixture::new();
    let missing = root.path().join("missing");
    assert_eq!(
        map_outcome(&policy(
            "worker",
            "rw",
            &one(&missing.to_string_lossy()),
            &[],
            &[]
        )),
        Err(denied())
    );
}
#[test]
fn edge_map_cjk_approved_root_ok() {
    let root = Fixture::new();
    let cjk = cjk_child(&root);
    let roots = one(&cjk.to_string_lossy());
    assert_eq!(
        map_outcome(&policy("worker", "rw", &roots, &[], &[])),
        Ok(vec![work(canon(&cjk), GrantedAccess::Writable)])
    );
}
#[test]
fn edge_map_reference_root_readonly_ok() {
    let root = Fixture::new();
    let refs = Fixture::new();
    let grants = map_native_paths(&policy(
        "worker",
        "rw",
        &one(&root.text()),
        &one(&refs.text()),
        &[],
    ))
    .expect("reference grants");
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0], work(canon(root.path()), GrantedAccess::Writable));
    assert!(is_ref(&grants[1]));
    assert_eq!(grants[1].native_path, canon(refs.path()));
    assert_eq!(grants[1].access, GrantedAccess::ReadOnly);
}
#[test]
fn edge_map_empty_reference_text_refused() {
    let root = Fixture::new();
    assert_eq!(
        map_outcome(&policy("worker", "rw", &one(&root.text()), &one(""), &[])),
        Err(denied())
    );
}
#[test]
fn edge_map_missing_reference_refused() {
    let root = Fixture::new();
    let missing = root.path().join("missing");
    assert_eq!(
        map_outcome(&policy(
            "worker",
            "rw",
            &one(&root.text()),
            &one(&missing.to_string_lossy()),
            &[],
        )),
        Err(denied())
    );
}
#[test]
fn edge_map_empty_reference_roots_ok() {
    let root = Fixture::new();
    let grants = map_outcome(&policy("worker", "rw", &one(&root.text()), &[], &[]));
    assert_eq!(
        grants,
        Ok(vec![work(canon(root.path()), GrantedAccess::Writable)])
    );
}
#[test]
fn edge_map_cjk_reference_root_ok() {
    let root = Fixture::new();
    let cjk = cjk_child(&root);
    let refs = one(&cjk.to_string_lossy());
    let grants = map_outcome(&policy("worker", "rw", &one(&root.text()), &refs, &[]))
        .expect("cjk reference grants");
    assert_eq!(grants.len(), 2);
    assert!(is_ref(&grants[1]));
    assert_eq!(grants[1].native_path, canon(&cjk));
    assert_eq!(grants[1].access, GrantedAccess::ReadOnly);
}
#[test]
fn edge_map_git_root_valid_ok() {
    let root = Fixture::new();
    let git = Fixture::new();
    let grants = map_native_paths(&policy(
        "worker",
        "rw",
        &one(&root.text()),
        &[],
        &one(&git.text()),
    ))
    .expect("git grants");
    assert_eq!(grants.len(), 2);
    assert!(matches!(grants[1].alias, LogicalAlias::GitMetadataRoot(_)));
    assert_eq!(grants[1].native_path, canon(git.path()));
    assert_eq!(grants[1].access, GrantedAccess::Writable);
}
#[test]
fn edge_map_empty_git_text_refused() {
    let root = Fixture::new();
    assert_eq!(
        map_outcome(&policy("worker", "rw", &one(&root.text()), &[], &one(""))),
        Err(denied())
    );
}

#[test]
fn edge_map_missing_git_refused() {
    let root = Fixture::new();
    let missing = root.path().join("missing");
    assert_eq!(
        map_outcome(&policy(
            "worker",
            "rw",
            &one(&root.text()),
            &[],
            &one(&missing.to_string_lossy()),
        )),
        Err(denied())
    );
}

#[test]
fn edge_map_empty_git_roots_ok() {
    let root = Fixture::new();
    let grants = map_outcome(&policy("worker", "rw", &one(&root.text()), &[], &[]));
    assert_eq!(
        grants,
        Ok(vec![work(canon(root.path()), GrantedAccess::Writable)])
    );
}
#[test]
fn edge_map_cjk_git_root_ok() {
    let root = Fixture::new();
    let cjk = cjk_child(&root);
    let git = one(&cjk.to_string_lossy());
    let grants = map_outcome(&policy("worker", "rw", &one(&root.text()), &[], &git))
        .expect("cjk git grants");
    assert_eq!(grants.len(), 2);
    assert!(matches!(grants[1].alias, LogicalAlias::GitMetadataRoot(_)));
    assert_eq!(grants[1].native_path, canon(&cjk));
}
#[test]
fn edge_map_duplicate_git_roots_ok() {
    let root = Fixture::new();
    let git = Fixture::new();
    let twice = vec![git.text(), git.text()];
    let grants = map_native_paths(&policy("worker", "rw", &one(&root.text()), &[], &twice))
        .expect("git grants");
    assert_eq!(grants.len(), 2);
    assert!(matches!(grants[1].alias, LogicalAlias::GitMetadataRoot(_)));
    assert_eq!(
        grants[1].native_path,
        std::fs::canonicalize(git.path()).expect("canonical git")
    );
    assert_eq!(grants[1].access, GrantedAccess::Writable);
}

#[test]
fn edge_canonicalize_whitespace_path_io_error() {
    let dir = Fixture::new();
    let got = canonical_outcome(&blank_child(&dir));
    if cfg!(windows) {
        assert_eq!(
            got,
            Ok(std::fs::canonicalize(dir.path()).expect("independent canonical fixture path"))
        );
    } else {
        assert_eq!(got, Err(io_failure()));
    }
}

#[test]
fn edge_map_whitespace_approved_refused() {
    let root = Fixture::new();
    let roots = one(&blank_child(&root).to_string_lossy());
    let got = map_outcome(&policy("worker", "rw", &roots, &[], &[]));
    if cfg!(windows) {
        assert_eq!(
            got,
            Ok(vec![work(
                std::fs::canonicalize(root.path()).expect("independent canonical fixture path"),
                GrantedAccess::Writable
            )])
        );
    } else {
        assert_eq!(got, Err(denied()));
    }
}

#[test]
fn edge_map_whitespace_reference_refused() {
    let root = Fixture::new();
    let refs = one(&blank_child(&root).to_string_lossy());
    let got = map_outcome(&policy("worker", "rw", &one(&root.text()), &refs, &[]));
    if cfg!(windows) {
        let canonical =
            std::fs::canonicalize(root.path()).expect("independent canonical fixture path");
        let grants = got.expect("reference grants");
        assert_eq!(grants.len(), 2);
        assert!(grants.iter().any(|grant| {
            matches!(grant.alias, LogicalAlias::Work)
                && grant.native_path == canonical
                && grant.access == GrantedAccess::Writable
        }));
        assert!(grants.iter().any(|grant| {
            is_ref(grant)
                && grant.native_path == canonical
                && grant.access == GrantedAccess::ReadOnly
        }));
    } else {
        assert_eq!(got, Err(denied()));
    }
}

#[test]
fn edge_map_whitespace_git_refused() {
    let root = Fixture::new();
    let git = one(&blank_child(&root).to_string_lossy());
    let got = map_outcome(&policy("worker", "rw", &one(&root.text()), &[], &git));
    if cfg!(windows) {
        let canonical =
            std::fs::canonicalize(root.path()).expect("independent canonical fixture path");
        let grants = got.expect("git grants");
        assert_eq!(grants.len(), 2);
        assert!(grants.iter().any(|grant| {
            matches!(grant.alias, LogicalAlias::Work)
                && grant.native_path == canonical
                && grant.access == GrantedAccess::Writable
        }));
        assert!(grants.iter().any(|grant| {
            matches!(grant.alias, LogicalAlias::GitMetadataRoot(_))
                && grant.native_path == canonical
                && grant.access == GrantedAccess::Writable
        }));
    } else {
        assert_eq!(got, Err(denied()));
    }
}

#[test]
fn edge_map_two_approved_roots_first_is_work() {
    let first = Fixture::new();
    let second = Fixture::new();
    let roots = vec![first.text(), second.text()];
    let grants = map_outcome(&policy("worker", "rw", &roots, &[], &[]));
    let only = work(canon(first.path()), GrantedAccess::Writable);
    assert_eq!(grants, Ok(vec![only]));
}

#[test]
fn edge_map_second_approved_missing_refused() {
    let first = Fixture::new();
    let missing = first.path().join("missing").to_string_lossy().into_owned();
    let roots = vec![first.text(), missing];
    assert_eq!(
        map_outcome(&policy("worker", "rw", &roots, &[], &[])),
        Err(denied())
    );
}

#[test]
fn edge_map_same_name_reference_roots_ok() {
    let root = Fixture::new();
    let parents: Vec<Fixture> = (0..3).map(|_| Fixture::new()).collect();
    let dirs: Vec<PathBuf> = parents.iter().map(|p| p.path().join("same")).collect();
    for dir in &dirs {
        std::fs::create_dir(dir).expect("same folder");
    }
    let refs: Vec<String> = dirs
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect();
    let grants = map_outcome(&policy("worker", "rw", &one(&root.text()), &refs, &[]))
        .expect("reference grants");
    assert_eq!(grants.len(), 4);
    for (grant, dir) in grants[1..].iter().zip(&dirs) {
        assert_eq!(
            grant.native_path,
            std::fs::canonicalize(dir).expect("canonical ref")
        );
        assert_eq!(grant.access, GrantedAccess::ReadOnly);
        assert!(is_ref(grant));
    }
}

#[test]
fn edge_check_escape_control_unc_ok() {
    skip_non_windows!();
    assert_eq!(
        escape(r"\\server\share\proj\a.txt", &[r"\\server\share\proj"]),
        Ok(())
    );
}

#[test]
fn edge_check_escape_control_parent_ok() {
    skip_non_windows!();
    assert_eq!(escape(r"C:\proj\..\proj\a.txt", &[r"C:\proj"]), Ok(()));
}

#[test]
fn edge_check_escape_control_private_root_ok() {
    skip_non_windows!();
    assert_eq!(
        escape(
            r"C:\Users\syntheticuser\secret\a.txt",
            &[r"C:\Users\syntheticuser\secret"]
        ),
        Ok(())
    );
}

#[test]
fn edge_check_escape_control_junction_ok() {
    skip_non_windows!();
    let root = Fixture::new();
    let inside = root.path().join("inside");
    std::fs::create_dir(&inside).expect("inside folder");
    std::fs::write(inside.join("f.txt"), b"c5").expect("root file");
    let link = root.path().join("link");
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&inside)
        .status()
        .expect("run mklink");
    assert!(made.success());
    let resolved = canonicalize_native_path(&link.join("f.txt"));
    std::fs::remove_dir(&link).expect("remove junction link only");
    let resolved = resolved.expect("inside junction resolves");
    assert_eq!(
        resolved,
        std::fs::canonicalize(inside.join("f.txt")).expect("real target")
    );
    assert_eq!(check_escape(&resolved, &[canon(root.path())]), Ok(()));
}

#[test]
fn researcher_writable_policy_is_refused() {
    assert_eq!(
        map_outcome(&policy("researcher", "rw", &[], &[], &[])),
        Err(invalid_input())
    );
}
