use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sign_in::store_plan::LoginStorage::{Folder, Volume};
use wefton_sign_in::store_plan::LoginsDirReason::{LoginsDirEnv, LoginsDirFlag, UserDefault};
use wefton_sign_in::store_plan::{
    LoginFolderDecision, LoginFolderEntry, LoginStorage, LoginVolumeLabels, LoginsDirReason,
    LoginsDirSelection, decide_login_folder, login_folders_of, login_volume_name,
    login_volume_owned, plan_login_store, resolve_logins_dir,
};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, LeaseOptions,
    OwnedEntry, PinnedEntry,
};

type Unit = Result<(), WeftonError>;
type Pin = Result<Box<dyn PinnedEntry>, WeftonError>;
type Bound = Result<Box<dyn FilesystemBoundary>, WeftonError>;
type Owned = Result<Box<dyn OwnedEntry>, WeftonError>;
type Tree = Result<Option<EntryIdentity>, WeftonError>;
type Decision = Result<LoginFolderDecision, WeftonError>;
type Selection = Result<LoginsDirSelection, WeftonError>;

#[derive(Clone, Copy)]
enum Node {
    File,
    Dir,
}
use Node::{Dir, File};

fn ident(node: Node) -> EntryIdentity {
    let kind = match node {
        Node::File => EntryKind::File,
        Node::Dir => EntryKind::Directory,
    };
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: SystemTime::UNIX_EPOCH,
        kind,
    }
}

fn unused() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fake: not used by store_plan".to_string(),
        details: BTreeMap::new(),
    }
}

struct Pinned(Option<Node>);

#[rustfmt::skip]
impl PinnedEntry for Pinned {
    fn identity(&self) -> Option<EntryIdentity> { self.0.map(ident) }
    fn check(&self) -> Unit { Ok(()) }
    fn check_parents(&self) -> Unit { Ok(()) }
    fn close(self: Box<Self>) -> Unit { Ok(()) }
}

struct Boundary {
    root: String,
    nodes: BTreeMap<String, Node>,
}

impl Boundary {
    fn at(&self, rel: &Path) -> String {
        let rel = rel.to_string_lossy().replace('\\', "/");
        match rel.trim_start_matches("./") {
            "" | "." => self.root.clone(),
            tail => format!("{}/{tail}", self.root),
        }
    }
}

#[rustfmt::skip]
impl FilesystemBoundary for Boundary {
    fn new_child_destination(&self, _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(unused())
    }
    fn create_symlink(&self, _relative: &Path, _target: &Path, _directory: bool) -> Result<(), WeftonError> {
        Err(unused())
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused())
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused())
    }
    fn identity(&self) -> EntryIdentity { ident(Node::Dir) }
    fn validate_for_launch(&self) -> Unit { Ok(()) }
    fn lease(&self, _: &Path, _: &LeaseOptions) -> Pin { Err(unused()) }
    fn stat(&self, rel: &Path) -> Tree { Ok(self.nodes.get(&self.at(rel)).map(|n| ident(*n))) }
    fn list(&self, rel: &Path) -> Result<Vec<PathBuf>, WeftonError> { let p = format!("{}/", self.at(rel)); Ok(self.nodes.keys().filter_map(|k| k.strip_prefix(p.as_str())).filter(|r| !r.contains('/')).map(|r| rel.join(r)).collect()) }
    fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> { Err(unused()) }
    fn create_file(&self, _: &Path, _: &[u8], _: u32) -> Owned { Err(unused()) }
    fn create_directory(&self, _: &Path) -> Owned { Err(unused()) }
    fn acquire_owned(&self, _: &Path, _: &EntryIdentity, _: &str) -> Owned { Err(unused()) }
    fn close(self: Box<Self>) -> Unit { Ok(()) }
}

#[derive(Default)]
struct FakeFs {
    nodes: BTreeMap<String, Node>,
    calls: AtomicUsize,
}

impl FakeFs {
    fn with(entries: &[(&str, Node)]) -> Self {
        let nodes = entries.iter().map(|(p, n)| (p.to_string(), *n));
        Self {
            nodes: nodes.collect(),
            calls: AtomicUsize::new(0),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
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
    fn checked_path(&self, path: &Path, allow_missing: bool) -> Pin {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.nodes.get(&*path.to_string_lossy()) {
            Some(node) => Ok(Box::new(Pinned(Some(*node)))),
            None if allow_missing => Ok(Box::new(Pinned(None))),
            None => Err(unused()),
        }
    }
    fn acquire(&self, request: &AcquisitionRequest) -> Bound {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let root = request.registered_source.to_string_lossy().into_owned();
        Ok(Box::new(Boundary { root, nodes: self.nodes.clone() }))
    }
    fn entry_stat(&self, _path: &Path) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> { Err(unused()) }
    fn real_path(&self, _path: &Path) -> Result<std::path::PathBuf, WeftonError> { Err(unused()) }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> { Err(unused()) }
}

fn env(pairs: &[(&str, &str)]) -> ChildEnvironment {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn resolve(pairs: &[(&str, &str)]) -> Selection {
    resolve_logins_dir(None, &env(pairs), Path::new("/home/u"), Path::new("/cwd"))
}

fn sel(path: &str, reason: LoginsDirReason) -> Selection {
    Ok(LoginsDirSelection {
        path: path.to_string(),
        reason,
    })
}

fn root(path: &str) -> LoginsDirSelection {
    LoginsDirSelection {
        path: path.to_string(),
        reason: LoginsDirFlag,
    }
}

fn want(path: &str, name: &str, create: bool, reused: bool) -> Decision {
    Ok(LoginFolderDecision {
        path: path.to_string(),
        name: name.to_string(),
        create,
        reused,
    })
}

fn decide(root: &str, name: &str, fs: &FakeFs) -> Decision {
    decide_login_folder(root, name, &[], false, fs)
}

fn plan(
    s: LoginStorage,
    p: &str,
    n: &str,
    b: Option<&LoginsDirSelection>,
    fs: &FakeFs,
) -> Decision {
    plan_login_store(s, p, n, b, &[], false, fs)
}

fn vol(name: &str, fs: &FakeFs) -> Decision {
    plan(Volume, "codex", name, None, fs)
}

fn guard(protected: &[String], name: &str, force: bool, fs: &FakeFs) -> Decision {
    plan_login_store(
        Folder,
        "codex",
        name,
        Some(&root("/l")),
        protected,
        force,
        fs,
    )
}

fn refused<T: Debug>(got: Result<T, WeftonError>) -> WeftonError {
    got.expect_err("a refusal is expected")
}

fn protected_lists() -> [Vec<String>; 5] {
    [
        vec![],
        vec![String::new()],
        vec!["   ".to_string()],
        vec!["码".to_string()],
        vec!["grok-login".to_string()],
    ]
}

fn obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn runtime(plugin_id: &str, fields: &[(&str, JsonValue)]) -> JsonValue {
    obj(&[("runtimes", obj(&[(plugin_id, obj(fields))]))])
}

fn entry(plugin_id: &str, folder: &str) -> LoginFolderEntry {
    LoginFolderEntry {
        plugin_id: plugin_id.to_string(),
        folder: folder.to_string(),
    }
}

fn labels(login: bool, runtime: &str, name: &str) -> LoginVolumeLabels {
    LoginVolumeLabels {
        wefton_login: login,
        wefton_runtime: runtime.to_string(),
        wefton_login_name: name.to_string(),
    }
}

fn reason_of(err: &WeftonError) -> Option<&str> {
    match err.details.get("reason") {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

#[test]
fn f5_logins_dir_flag_beats_env_and_default() {
    let env = env(&[("WEFTON_LOGINS_DIR", "/x/from-env")]);
    let got = resolve_logins_dir(
        Some("/x/explicit"),
        &env,
        Path::new("/home/u"),
        Path::new("/cwd"),
    );
    assert_eq!(got, sel("/x/explicit", LoginsDirFlag));
}

#[test]
fn f5_logins_dir_env_beats_default() {
    let got = resolve(&[("WEFTON_LOGINS_DIR", "/x/from-env")]);
    assert_eq!(got, sel("/x/from-env", LoginsDirEnv));
}

#[test]
fn f5_logins_dir_user_default_under_home() {
    let got = resolve(&[]);
    assert_eq!(got, sel("/home/u/.wefton/logins", UserDefault));
}

#[test]
fn f5_logins_dir_backslashes_become_forward_slashes() {
    let got = resolve_logins_dir(
        Some("D:\\登入 資料\\logins"),
        &env(&[]),
        Path::new("/home/u"),
        Path::new("/cwd"),
    );
    assert_eq!(got, sel("D:/登入 資料/logins", LoginsDirFlag));
}

#[test]
fn f5_logins_dir_unc_becomes_forward_slashes() {
    let unc = "\\\\server\\share\\logins";
    let got = resolve_logins_dir(
        Some(unc),
        &env(&[]),
        Path::new("/home/u"),
        Path::new("/cwd"),
    );
    assert_eq!(got, sel("//server/share/logins", LoginsDirFlag));
}

#[test]
fn f5_logins_dir_default_with_backslash_home() {
    let got = resolve_logins_dir(
        None,
        &env(&[]),
        Path::new("C:\\Users\\me"),
        Path::new("/cwd"),
    );
    assert_eq!(got, sel("C:/Users/me/.wefton/logins", UserDefault));
}

#[test]
fn f1_login_folders_of_lists_runtime_folders() {
    let table = obj(&[(
        "runtimes",
        obj(&[
            ("openai.codex", obj(&[("folder", text("codex-container"))])),
            ("cursor.cursor", obj(&[("folder", text("cursor-login"))])),
        ]),
    )]);
    let want_entries = vec![
        entry("cursor.cursor", "cursor-login"),
        entry("openai.codex", "codex-container"),
    ];
    assert_eq!(login_folders_of(&table), want_entries);
}

#[test]
fn f1_decide_missing_folder_is_created() {
    let got = decide("/l", "codex-container", &FakeFs::default());
    assert_eq!(
        got,
        want("/l/codex-container", "codex-container", true, false)
    );
}

#[test]
fn f1_decide_empty_folder_is_used() {
    let fs = FakeFs::with(&[("/l/main", Dir)]);
    assert_eq!(
        decide("/l", "main", &fs),
        want("/l/main", "main", false, false)
    );
}

#[test]
fn f1_decide_nonempty_refused_without_force() {
    let fs = FakeFs::with(&[("/l/main", Dir), ("/l/main/auth.json", File)]);
    let err = refused(decide("/l", "main", &fs));
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some("login_folder_not_empty"));
    assert!(err.message.contains("auth.json"));
    assert!(err.message.contains("--force-reuse"));
}

#[test]
fn f1_decide_nonempty_reused_with_force() {
    let fs = FakeFs::with(&[("/l/main", Dir), ("/l/main/auth.json", File)]);
    let got = decide_login_folder("/l", "main", &[], true, &fs);
    assert_eq!(got, want("/l/main", "main", false, true));
}

#[test]
fn b6_decide_empty_log_tmp_helpers_proceeds() {
    let fs = FakeFs::with(&[("/l/main", Dir), ("/l/main/log", Dir), ("/l/main/tmp", Dir)]);
    assert_eq!(
        decide("/l", "main", &fs),
        want("/l/main", "main", false, false)
    );
}

#[test]
fn b6_decide_unknown_entry_refused_names_remedy() {
    let fs = FakeFs::with(&[
        ("/l/main", Dir),
        ("/l/main/log", Dir),
        ("/l/main/tmp", Dir),
        ("/l/main/notes.txt", File),
    ]);
    let err = refused(decide("/l", "main", &fs));
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some("login_folder_not_empty"));
    assert!(err.message.contains("notes.txt"));
    assert!(err.message.contains("--force-reuse"));
}

#[test]
fn f1_decide_protected_refused_even_with_force() {
    let fs = FakeFs::default();
    let protected = ["Codex-Login".to_string()];
    let err = refused(decide_login_folder(
        "/l",
        "codex-login",
        &protected,
        true,
        &fs,
    ));
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&err), Some("login_folder_protected"));
    assert_eq!(fs.calls(), 0);
}

#[test]
fn f1_decide_invalid_name_refused() {
    let fs = FakeFs::default();
    let err = refused(decide("/l", "Main", &fs));
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(fs.calls(), 0);
}

#[test]
fn f5_decide_path_uses_forward_slashes() {
    let got = decide("D:\\登入 資料\\logins", "main", &FakeFs::default());
    assert_eq!(got, want("D:/登入 資料/logins/main", "main", true, false));
}

#[test]
fn f1_volume_name_joins_runtime_and_name() {
    let got = login_volume_name("codex", "main");
    assert_eq!(got, Ok("wefton-login-codex-main".to_string()));
}

#[test]
fn f1_volume_name_rejects_non_plain_name() {
    let err = refused(login_volume_name("codex", "Main"));
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f1_plan_volume_storage_names_volume() {
    let fs = FakeFs::default();
    assert_eq!(
        vol("main", &fs),
        want("volume:wefton-login-codex-main", "main", true, false)
    );
    assert_eq!(fs.calls(), 0);
}

#[test]
fn f1_plan_folder_storage_under_selected_root() {
    let got = plan(
        Folder,
        "codex",
        "main",
        Some(&root("/l")),
        &FakeFs::default(),
    );
    assert_eq!(got, want("/l/main", "main", true, false));
}

#[test]
fn f1_plan_volume_rejects_non_plain_name() {
    let err = refused(vol("Main", &FakeFs::default()));
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f1_volume_owned_when_all_labels_match() {
    assert!(login_volume_owned(
        &labels(true, "codex", "main"),
        "codex",
        "main"
    ));
}

#[test]
fn f1_volume_not_owned_without_login_label() {
    assert!(!login_volume_owned(
        &labels(false, "codex", "main"),
        "codex",
        "main"
    ));
}

#[test]
fn f1_volume_not_owned_for_other_runtime() {
    assert!(!login_volume_owned(
        &labels(true, "cursor", "main"),
        "codex",
        "main"
    ));
}

#[test]
fn f1_volume_not_owned_for_other_name() {
    assert!(!login_volume_owned(
        &labels(true, "codex", "other"),
        "codex",
        "main"
    ));
}

#[test]
fn edge_resolve_override_inputs() {
    let from_env = env(&[("WEFTON_LOGINS_DIR", "/x/from-env")]);
    let none = env(&[]);
    let home = Path::new("/home/u");
    let blank = resolve_logins_dir(Some("   "), &none, home, Path::new("/cwd"));
    assert_eq!(blank, sel("   ", LoginsDirFlag));
    let empty = resolve_logins_dir(Some(""), &from_env, home, Path::new("/cwd"));
    assert_eq!(empty, sel("/x/from-env", LoginsDirEnv));
    let absent = resolve_logins_dir(None, &from_env, home, Path::new("/cwd"));
    assert_eq!(absent, sel("/x/from-env", LoginsDirEnv));
    let relative = resolve_logins_dir(Some("l/main"), &none, home, Path::new("/cwd"));
    assert_eq!(relative, sel("l/main", LoginsDirFlag));
}

#[test]
fn edge_resolve_env_inputs() {
    let user = || sel("/home/u/.wefton/logins", UserDefault);
    assert_eq!(resolve(&[("WEFTON_LOGINS_DIR", "")]), user());
    assert_eq!(resolve(&[]), user());
    assert_eq!(resolve(&[("OTHER", "/x/other")]), user());
    assert_eq!(resolve(&[("WEFTON_LOGINS", "/x/near")]), user());
    assert_eq!(
        resolve(&[("WEFTON_LOGINS_DIR", "   ")]),
        sel("   ", LoginsDirEnv)
    );
    let cjk = resolve(&[("WEFTON_LOGINS_DIR", "D:\\登入 資料\\logins")]);
    assert_eq!(cjk, sel("D:/登入 資料/logins", LoginsDirEnv));
}

#[test]
fn edge_resolve_home_inputs() {
    let home = |path: &str| resolve_logins_dir(None, &env(&[]), Path::new(path), Path::new("/cwd"));
    assert_eq!(home(""), sel("/.wefton/logins", UserDefault));
    assert_eq!(home("  "), sel("  /.wefton/logins", UserDefault));
    assert_eq!(home("home/u"), sel("home/u/.wefton/logins", UserDefault));
    assert_eq!(
        home("/home/用戶"),
        sel("/home/用戶/.wefton/logins", UserDefault)
    );
}

#[test]
fn edge_folders_of_inputs() {
    let none: Vec<LoginFolderEntry> = Vec::new();
    assert_eq!(login_folders_of(&text("")), none);
    assert_eq!(login_folders_of(&JsonValue::Array(Vec::new())), none);
    assert_eq!(login_folders_of(&obj(&[("runtimes", obj(&[]))])), none);
    assert_eq!(login_folders_of(&obj(&[])), none);
    let blank = runtime("openai.codex", &[("folder", text("  "))]);
    assert_eq!(login_folders_of(&blank), vec![entry("openai.codex", "  ")]);
    let no_folder = runtime("x.y", &[]);
    assert_eq!(login_folders_of(&no_folder), vec![entry("x.y", "")]);
    let extra = runtime(
        "openai.codex",
        &[
            ("folder", text("codex-container")),
            ("instructions", text("text")),
        ],
    );
    assert_eq!(
        login_folders_of(&extra),
        vec![entry("openai.codex", "codex-container")]
    );
    let cjk = runtime("中文.runtime", &[("folder", text("main"))]);
    assert_eq!(login_folders_of(&cjk), vec![entry("中文.runtime", "main")]);
}

#[test]
fn edge_decide_logins_dir_refusals() {
    for path in ["", "   ", "l/main"] {
        let fs = FakeFs::default();
        let err = refused(decide(path, "main", &fs));
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&err), Some("logins_dir_invalid"));
        assert_eq!(fs.calls(), 0);
    }
}

#[test]
fn edge_decide_plain_root_ok() {
    let got = decide("/l", "main", &FakeFs::default());
    assert_eq!(got, want("/l/main", "main", true, false));
}

#[test]
fn edge_decide_name_inputs() {
    let fs = FakeFs::default();
    let (s63, s64, s65) = ("a".repeat(63), "a".repeat(64), "a".repeat(65));
    assert_eq!(decide("/l", "0", &fs), want("/l/0", "0", true, false));
    assert_eq!(
        decide("/l", &s63, &fs),
        want(&format!("/l/{s63}"), &s63, true, false)
    );
    assert_eq!(
        decide("/l", &s64, &fs),
        want(&format!("/l/{s64}"), &s64, true, false)
    );
    let long = refused(decide("/l", &s65, &fs));
    assert_eq!(reason_of(&long), Some("login_folder_name_invalid"));
    let fresh = FakeFs::default();
    for name in ["", "   ", "main/extra", "../up", "登入"] {
        let err = refused(decide("/l", name, &fresh));
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&err), Some("login_folder_name_invalid"));
    }
    assert_eq!(fresh.calls(), 0);
}

#[test]
fn edge_decide_protected_inputs() {
    let fs = FakeFs::default();
    for protected in &protected_lists() {
        let got = decide_login_folder("/l", "codex-login", protected, false, &fs);
        assert_eq!(got, want("/l/codex-login", "codex-login", true, false));
    }
    let dup = ["codex-login".to_string(), "CODEX-LOGIN".to_string()];
    let got = decide_login_folder("/l", "codex-login", &dup, false, &fs);
    assert_eq!(refused(got).code, ErrorCode::Forbidden);
}

#[test]
fn edge_decide_protected_absent_ok() {
    let fs = FakeFs::default();
    let got = decide_login_folder("/l", "codex-login", &[], true, &fs);
    assert_eq!(got, want("/l/codex-login", "codex-login", true, false));
}

#[test]
fn edge_decide_force_false_refuses_nonempty() {
    let fs = FakeFs::with(&[("/l/main", Dir), ("/l/main/auth.json", File)]);
    let err = refused(decide("/l", "main", &fs));
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some("login_folder_not_empty"));
    assert!(err.message.contains("auth.json"));
    assert!(err.message.contains("--force-reuse"));
}

#[test]
fn edge_decide_fs_states() {
    let got = decide("/l", "main", &FakeFs::default());
    assert_eq!(got, want("/l/main", "main", true, false));
    let file = FakeFs::with(&[("/l/main", File)]);
    let err = refused(decide("/l", "main", &file));
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some("login_folder_not_a_folder"));
}

#[test]
fn edge_volume_name_plugin_inputs() {
    let blank = login_volume_name("  ", "main");
    assert_eq!(blank, Ok("wefton-login-  -main".to_string()));
    assert_eq!(
        login_volume_name("", "main"),
        Ok("wefton-login--main".to_string())
    );
    let unknown = login_volume_name("unknown", "main");
    assert_eq!(unknown, Ok("wefton-login-unknown-main".to_string()));
    assert_eq!(
        login_volume_name("码", "main"),
        Ok("wefton-login-码-main".to_string())
    );
}

#[test]
fn edge_volume_name_name_inputs() {
    let (s63, s64, s65) = ("a".repeat(63), "a".repeat(64), "a".repeat(65));
    let main = login_volume_name("codex", "main");
    assert_eq!(main, Ok("wefton-login-codex-main".to_string()));
    assert_eq!(
        login_volume_name("codex", "0"),
        Ok("wefton-login-codex-0".to_string())
    );
    let ok63 = format!("wefton-login-codex-{s63}");
    assert_eq!(login_volume_name("codex", &s63), Ok(ok63));
    let ok64 = format!("wefton-login-codex-{s64}");
    assert_eq!(login_volume_name("codex", &s64), Ok(ok64));
    let long = refused(login_volume_name("codex", &s65));
    assert_eq!(reason_of(&long), Some("login_folder_name_invalid"));
    for name in ["", "   ", "main/extra", "登入"] {
        let err = refused(login_volume_name("codex", name));
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn edge_plan_volume_states() {
    let fs = FakeFs::default();
    let got = plan(Volume, "codex", "main", Some(&root("/l")), &fs);
    assert_eq!(
        got,
        want("volume:wefton-login-codex-main", "main", true, false)
    );
    assert_eq!(fs.calls(), 0);
}

#[test]
fn edge_plan_root_refusals() {
    let fs = FakeFs::default();
    let none = refused(plan(Folder, "codex", "main", None, &fs));
    assert_eq!(reason_of(&none), Some("logins_dir_invalid"));
    for path in ["", "   ", "l"] {
        let err = refused(plan(Folder, "codex", "main", Some(&root(path)), &fs));
        assert_eq!(reason_of(&err), Some("logins_dir_invalid"));
    }
}

#[test]
fn edge_plan_folder_states() {
    let fs = FakeFs::default();
    assert_eq!(
        guard(&[], "main", false, &fs),
        want("/l/main", "main", true, false)
    );
    let empty = FakeFs::with(&[("/l/main", Dir)]);
    assert_eq!(
        guard(&[], "main", false, &empty),
        want("/l/main", "main", false, false)
    );
    let full = FakeFs::with(&[("/l/main", Dir), ("/l/main/auth.json", File)]);
    assert_eq!(
        guard(&[], "main", true, &full),
        want("/l/main", "main", false, true)
    );
    let unforced = refused(guard(&[], "main", false, &full));
    assert_eq!(reason_of(&unforced), Some("login_folder_not_empty"));
    let file = FakeFs::with(&[("/l/main", File)]);
    let not_folder = refused(guard(&[], "main", false, &file));
    assert_eq!(reason_of(&not_folder), Some("login_folder_not_a_folder"));
    let cjk = plan(Folder, "codex", "main", Some(&root("/l/登入")), &fs);
    assert_eq!(cjk, want("/l/登入/main", "main", true, false));
}

#[test]
fn edge_plan_protected_inputs() {
    let fs = FakeFs::default();
    for protected in &protected_lists() {
        assert_eq!(
            guard(protected, "main", false, &fs),
            want("/l/main", "main", true, false)
        );
    }
    let named = ["Codex-Login".to_string()];
    assert_eq!(
        refused(guard(&named, "codex-login", true, &fs)).code,
        ErrorCode::Forbidden
    );
    let dup = ["codex-login".to_string(), "CODEX-LOGIN".to_string()];
    assert_eq!(
        refused(guard(&dup, "codex-login", false, &fs)).code,
        ErrorCode::Forbidden
    );
}

#[test]
fn edge_plan_name_inputs() {
    let fs = FakeFs::default();
    let (s63, s64, s65) = ("a".repeat(63), "a".repeat(64), "a".repeat(65));
    assert_eq!(
        vol("main", &fs),
        want("volume:wefton-login-codex-main", "main", true, false)
    );
    assert_eq!(
        vol("0", &fs),
        want("volume:wefton-login-codex-0", "0", true, false)
    );
    let p63 = format!("volume:wefton-login-codex-{s63}");
    assert_eq!(vol(&s63, &fs), want(&p63, &s63, true, false));
    let p64 = format!("volume:wefton-login-codex-{s64}");
    assert_eq!(vol(&s64, &fs), want(&p64, &s64, true, false));
    let long = refused(vol(&s65, &fs));
    assert_eq!(reason_of(&long), Some("login_folder_name_invalid"));
    for name in ["", "   ", "main/extra", "登入"] {
        let err = refused(vol(name, &fs));
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&err), Some("login_folder_name_invalid"));
    }
}

#[test]
fn edge_plan_plugin_inputs() {
    let fs = FakeFs::default();
    for plugin in ["codex", "", "  ", "unknown", "码"] {
        let path = format!("volume:wefton-login-{plugin}-main");
        let got = plan(Volume, plugin, "main", None, &fs);
        assert_eq!(got, want(&path, "main", true, false));
    }
}

#[test]
fn edge_volume_owned_plugin_inputs() {
    let owned = labels(true, "codex", "main");
    assert!(login_volume_owned(&owned, "codex", "main"));
    for plugin in ["", "  ", "cursor", "码"] {
        assert!(!login_volume_owned(&owned, plugin, "main"));
    }
}

#[test]
fn edge_volume_owned_name_inputs() {
    let owned = labels(true, "codex", "main");
    assert!(login_volume_owned(&owned, "codex", "main"));
    for name in ["", "  ", "other", "Main", "码"] {
        assert!(!login_volume_owned(&owned, "codex", name));
    }
}

#[test]
fn edge_volume_owned_label_inputs() {
    assert!(!login_volume_owned(
        &labels(true, "", "main"),
        "codex",
        "main"
    ));
    assert!(!login_volume_owned(
        &labels(true, "codex", "  "),
        "codex",
        "main"
    ));
    assert!(!login_volume_owned(
        &labels(true, "码", "main"),
        "codex",
        "main"
    ));
}
