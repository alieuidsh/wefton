use super::*;
use std::collections::BTreeMap;
use wefton_state_ports::store::{InsertRecord, StatePorts};

#[test]
fn terminal_defaults_refuse_a_model_claim() {
    let env: BTreeMap<String, String> = [("WEFTON_ACTOR".to_string(), "model:atlas".to_string())]
        .into_iter()
        .collect();
    let saved = wefton_cli::cli_context::SavedContext {
        actor: None,
        project: None,
    };
    assert!(terminal_defaults(&env, &saved).is_err());
}

fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |name| {
        owned
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
}

const USER: &str = if cfg!(windows) { "USERNAME" } else { "USER" };

#[test]
fn ctx_default_actor_order() {
    let all = [
        ("WEFTON_ACTOR", "human:alice"),
        ("WEFTON_AGENT_ID", "agent_1"),
        (USER, "bob"),
    ];
    assert_eq!(default_actor(&env_of(&all), true), None);
    assert_eq!(
        default_actor(&env_of(&[("WEFTON_ACTOR", "human:alice")]), true).as_deref(),
        Some("human:alice")
    );
    assert_eq!(
        default_actor(&env_of(&[("WEFTON_ACTOR", "agent:a9")]), true).as_deref(),
        Some("agent:a9")
    );
    assert_eq!(
        default_actor(&env_of(&all[1..]), true).as_deref(),
        Some("agent:agent_1")
    );
    assert_eq!(default_actor(&env_of(&all[2..]), true), None);
    assert_eq!(default_actor(&env_of(&all[2..]), false), None);
    assert_eq!(default_actor(&env_of(&[(USER, "   ")]), true), None);
    assert_eq!(default_actor(&env_of(&[]), true), None);
    let context = global_context_from(&env_of(&all), true);
    assert_eq!(context.actor.as_deref(), None);
}

#[test]
fn ctx_project_env_names_share_one_precedence() {
    // `WEFTON_PROJECT` wins, then `WEFTON_PROJECT_ID`, here as in
    // `resolve_saved_or_env` — one path ignored the first name.
    let context = global_context_from(&env_of(&[("WEFTON_PROJECT", "proj-a")]), false);
    assert_eq!(context.project.as_deref(), Some("proj-a"));
    let context = global_context_from(&env_of(&[("WEFTON_PROJECT_ID", "proj-b")]), false);
    assert_eq!(context.project.as_deref(), Some("proj-b"));
    let context = global_context_from(
        &env_of(&[
            ("WEFTON_PROJECT", "proj-a"),
            ("WEFTON_PROJECT_ID", "proj-b"),
        ]),
        false,
    );
    assert_eq!(context.project.as_deref(), Some("proj-a"));
    let context = global_context_from(&env_of(&[("WEFTON_PROJECT", "   ")]), false);
    assert_eq!(context.project, None);
}

#[test]
fn ctx_tty_never_implies_human() {
    assert_eq!(default_actor(&env_of(&[(USER, "bob")]), true), None);
    assert_eq!(
        default_actor(&env_of(&[("WEFTON_ACTOR", "model:atlas")]), true),
        None,
        "a bare model claim is no default actor"
    );
    assert_eq!(
        default_actor(&env_of(&[("WEFTON_AGENT_ID", "a"), (USER, "bob")]), true).as_deref(),
        Some("agent:a")
    );
    assert_eq!(
        default_actor(&env_of(&[("WEFTON_ACTOR", "agent:a"), (USER, "bob")]), true).as_deref(),
        Some("agent:a")
    );
}

#[test]
fn ctx_bad_actor_env_refused() {
    for bad in ["human:   ", "bogus", "agent:", "human"] {
        let env = env_of(&[
            ("WEFTON_ACTOR", bad),
            ("WEFTON_AGENT_ID", "agent_1"),
            (USER, "bob"),
        ]);
        assert_eq!(default_actor(&env, true), None, "{bad:?}");
    }
    let error = missing_actor();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("actor"), "{}", error.message);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_error".into()))
    );
}

#[test]
fn ctx_data_dir_default() {
    let expected = wefton_host_state::core_locations::resolve_data_dir(None).unwrap();
    let context = global_context_from(&env_of(&[]), false);
    assert_eq!(context.data_dir, expected.path);
    assert_eq!(
        context.data_source,
        match expected.source {
            wefton_host_state::core_locations::LocationSource::Environment => "env",
            wefton_host_state::core_locations::LocationSource::Default => "default",
            wefton_host_state::core_locations::LocationSource::Pointer => "pointer",
            wefton_host_state::core_locations::LocationSource::Flag => "flag",
            wefton_host_state::core_locations::LocationSource::DataFolder => "data-folder",
        }
    );
    let flag = ["status", "--data-dir", "/flag/dir"].map(str::to_owned);
    assert_eq!(
        wefton_cli::cli_dispatch::scan_global_argv(&flag).unwrap(),
        Some(PathBuf::from("/flag/dir"))
    );
    let error = missing_data_dir();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("data_dir_missing".into()))
    );
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

struct Store {
    root: PathBuf,
    state: wefton_storage::st_store::StorageStatePorts,
}

fn store(root: &Path) -> Store {
    let pin = wefton_storage::st_must_exist::pin_data_dir(root).unwrap();
    let state = wefton_storage::st_store::storage_state_ports(
        read_only_store(&pin, root.to_path_buf()),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(2),
                max_segment_bytes: 1 << 20,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap()),
    );
    Store {
        root: root.to_path_buf(),
        state,
    }
}

impl Store {
    fn project(&self, id: &str, repo: &Path, worktree: Option<&Path>) {
        let fields: BTreeMap<String, JsonValue> = [
            ("name".to_owned(), text(id)),
            ("repo".to_owned(), text(repo.to_str().unwrap())),
            ("createdAt".to_owned(), text("2026-01-01T00:00:00.000Z")),
        ]
        .into();
        self.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
        std::fs::create_dir_all(self.root.join("projects").join(id).join("locks")).unwrap();
        if let Some(worktree) = worktree {
            let fields: BTreeMap<String, JsonValue> = [
                ("projectId".to_owned(), text(id)),
                ("worktree".to_owned(), text(worktree.to_str().unwrap())),
            ]
            .into();
            self.state
                .project_store(id)
                .unwrap()
                .insert(
                    "agents",
                    &InsertRecord {
                        id: format!("agent_{}", &id[8..]),
                        fields,
                    },
                )
                .unwrap();
        }
    }
}

const A: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "project_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "project_cccccccccccccccccccccccccccccccc";
const D: &str = "project_dddddddddddddddddddddddddddddddd";

#[test]
fn ctx_project_from_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    for dir in [
        "data/locks",
        "a/sub",
        "wt-a/deep",
        "b",
        "a/inner/x",
        "elsewhere",
    ] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let store = store(&data);
    store.project(A, &root.join("a"), Some(&root.join("wt-a")));
    store.project(B, &root.join("b"), None);
    let guess = |cwd: &str| project_for_dir(&data, &root.join(cwd)).unwrap();
    assert_eq!(guess("a/sub"), ProjectGuess::Found(A.into()));
    assert_eq!(guess("b/../a/sub"), ProjectGuess::Found(A.into()));
    assert_eq!(guess("wt-a/deep"), ProjectGuess::Found(A.into()));
    assert_eq!(guess("b"), ProjectGuess::Found(B.into()));
    assert_eq!(guess("elsewhere"), ProjectGuess::NotFound);
    let mut context = global_context_from(&env_of(&[]), false);
    context.data_dir = data.clone();
    let outside =
        found_or_tie(project_guess_at(None, &context, Some(&root.join("elsewhere"))).unwrap())
            .unwrap()
            .ok_or_else(|| missing_project(&[]))
            .unwrap_err();
    assert!(outside.message.contains("project"), "{}", outside.message);
    assert_eq!(
        project_guess_at(Some(B), &context, Some(&root.join("a/sub"))).unwrap(),
        ProjectGuess::Found(B.into())
    );
    context.project = Some(B.into());
    assert_eq!(
        project_guess_at(None, &context, Some(&root.join("a/sub"))).unwrap(),
        ProjectGuess::Found(B.into())
    );
    context.project = None;
    store.project(C, &root.join("a/inner"), None);
    assert_eq!(guess("a/inner/x"), ProjectGuess::Found(C.into()));
    assert_eq!(guess("a/sub"), ProjectGuess::Found(A.into()));
    store.project(D, &root.join("b"), None);
    let tie = guess("b");
    assert_eq!(tie, ProjectGuess::Tie(vec![B.into(), D.into()]));
    let error =
        found_or_tie(project_guess_at(None, &context, Some(&root.join("b"))).unwrap()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains(B) && error.message.contains(D),
        "{}",
        error.message
    );
    assert_eq!(
        project_for_dir(&root.join("absent"), &root.join("a")).unwrap(),
        ProjectGuess::NotFound
    );
    assert!(!root.join("absent").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn cli_paths_translate_or_refuse_naming_the_linux_path() {
    use wefton_isolation_backends::wsl;
    // Plain paths pass through everywhere.
    assert_eq!(translate_cli_path("/mnt/c/x").unwrap(), "/mnt/c/x");
    assert_eq!(translate_cli_path("relative/x").unwrap(), "relative/x");
    let drives = wsl::host_windows_drives();
    if drives.is_empty() {
        eprintln!("SKIP drive-spelling translation: no Windows drive is mounted here");
        return;
    }
    let letter = drives[0]
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap()
        .to_ascii_lowercase();
    assert_eq!(
        translate_cli_path(&format!("{letter}:\\Some\\Path")).unwrap(),
        format!("{}/Some/Path", drives[0].display())
    );
    let missing = ('c'..='z')
        .map(|letter| letter.to_string())
        .find(|letter| wsl::translate_drive_path(&format!("{letter}:/x"), &drives).is_none())
        .expect("an unmounted drive letter");
    let error =
        translate_cli_path(&format!("{missing}:\\Some\\Path")).expect_err("unmounted drive");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains(&format!("/mnt/{missing}/")),
        "the refusal names the Linux path: {}",
        error.message
    );
}

#[cfg(windows)]
#[test]
fn cli_paths_pass_through_untouched_on_windows() {
    // Native drive paths work natively on Windows; translation is only
    // for a leading agent spelling that must map onto WSL mounts.
    assert_eq!(
        translate_cli_path(r"C:\Some\Path").unwrap(),
        r"C:\Some\Path"
    );
    assert_eq!(translate_cli_path("C:/Some/Path").unwrap(), "C:/Some/Path");
    assert_eq!(translate_cli_path("relative/x").unwrap(), "relative/x");
}

#[cfg(target_os = "linux")]
#[test]
fn plain_linux_keeps_windows_looking_path() {
    if wefton_isolation_backends::wsl::detect().is_none() {
        assert_eq!(translate_cli_path(r"Q:\x").unwrap(), r"Q:\x");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn wsl_path_boundaries() {
    let drives = vec![std::path::PathBuf::from("/mnt/c")];
    assert_eq!(
        translate_cli_path_in_wsl(r"C:\a\..\b", &drives).unwrap(),
        "/mnt/c/b"
    );
    assert!(translate_cli_path_in_wsl(r"C:\..\b", &drives).is_err());
    assert!(translate_cli_path_in_wsl(r"\\wsl$\other\x", &drives).is_err());
    assert!(translate_cli_path_in_wsl(r"Z:\x", &drives).is_err());
}
