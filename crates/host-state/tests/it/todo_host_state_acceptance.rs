//! ACCEPTANCE:

use std::collections::BTreeMap;

use std::path::{Path, PathBuf};
use wefton_feature_ports::setup::SetupScreen;
use wefton_host_state::core_locations::{self as locations, LocationSource, PointerRecord};
use wefton_host_state::setup_store::{self as setup, SetupAnswer, SetupLanguage, SetupViewState};

fn isolated(name: &str) -> Option<tempfile::TempDir> {
    if std::env::var_os("HOST_STATE_CHILD").is_some() {
        return None;
    }
    let root = tempfile::Builder::new()
        .prefix("wefton 空間 ")
        .tempdir()
        .unwrap();
    println!("{}", root.path().display());
    std::fs::create_dir_all(root.path().join("config/wefton")).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("todo_host_state_acceptance::{name}"),
            "--nocapture",
        ])
        .current_dir(root.path())
        .env("HOST_STATE_CHILD", "1")
        .env("HOME", root.path())
        .env("USERPROFILE", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("APPDATA", root.path().join("config"))
        .status()
        .unwrap();
    assert!(status.success());
    Some(root)
}
fn file(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, b"fixture").unwrap();
}
fn pointer(data: &Path, sandbox: &Path) {
    std::fs::write(
        locations::pointer_file(),
        serde_json::json!({"dataDir":data,"sandbox":sandbox}).to_string(),
    )
    .unwrap();
}
fn cwd() -> PathBuf {
    std::env::current_dir().unwrap()
}

#[test]
fn todo_host_state_sandbox_precedence() {
    if isolated("todo_host_state_sandbox_precedence").is_some() {
        return;
    }
    let root = cwd();
    let data = root.join("data");
    let flag = root.join("flag");
    let recorded = root.join("recorded");
    let df = data.join("sandbox.json");
    let wf = root.join("sandbox.json");
    for p in [&flag, &recorded, &df, &wf] {
        file(p);
    }
    pointer(&data, &recorded);
    let result = locations::resolve_sandbox(Some(&flag), &data);
    assert!(result.is_ok());
    let found = result.unwrap();
    assert!(found.is_some());
    let found = found.unwrap();
    assert_eq!(
        (found.path, found.source),
        (flag.clone(), LocationSource::Flag)
    );
    let found = locations::resolve_sandbox(None, &data).unwrap();
    assert!(found.is_some());
    let found = found.unwrap();
    assert_eq!(
        (found.path, found.source),
        (recorded.clone(), LocationSource::Pointer)
    );
    std::fs::remove_file(recorded).unwrap();
    let found = locations::resolve_sandbox(None, &data).unwrap();
    assert!(found.is_some());
    let found = found.unwrap();
    assert_eq!(
        (found.path, found.source),
        (df.clone(), LocationSource::DataFolder)
    );
    std::fs::remove_file(df).unwrap();
    // A sandbox file in the current folder is never used by itself.
    assert!(wf.exists());
    assert!(locations::resolve_sandbox(None, &data).unwrap().is_none());
}
#[test]
fn todo_host_state_sandbox_root_mismatch() {
    if isolated("todo_host_state_sandbox_root_mismatch").is_some() {
        return;
    }
    let root = cwd();
    let a = root.join("a");
    let b = root.join("b");
    let pa = a.join("sandbox.json");
    let pb = b.join("sandbox.json");
    file(&pa);
    file(&pb);
    pointer(&a, &pa);
    let found = locations::resolve_sandbox(None, &b).unwrap().unwrap();
    assert_eq!((found.path, found.source), (pb, LocationSource::DataFolder));
}
#[test]
fn todo_host_state_sandbox_relative_explicit() {
    if isolated("todo_host_state_sandbox_relative_explicit").is_some() {
        return;
    }
    let root = cwd();
    let data = root.join("data");
    for name in ["settings/sandbox.json", "settings\\sandbox.json"] {
        file(&data.join(name));
        let result = locations::resolve_sandbox(Some(Path::new(name)), &data);
        assert!(result.is_err());
        let error = result.unwrap_err();
        assert!(error.message.contains(name));
    }
    std::fs::create_dir_all(root.join("directory")).unwrap();
    assert!(locations::resolve_sandbox(Some(Path::new("directory")), &data).is_err());
    let nested = root.join("existing/nested.json");
    file(&nested);
    let result = locations::resolve_sandbox(Some(Path::new("existing/nested.json")), &data);
    assert!(result.is_ok());
    let found = result.unwrap().unwrap();
    assert_eq!((found.path, found.source), (nested, LocationSource::Flag));
}
#[test]
fn todo_host_state_sandbox_bare_and_absent() {
    if isolated("todo_host_state_sandbox_bare_and_absent").is_some() {
        return;
    }
    let data = cwd().join("data");
    let path = data.join("chosen.json");
    file(&path);
    let result = locations::resolve_sandbox(Some(Path::new("chosen.json")), &data);
    assert!(result.is_ok());
    let found = result.unwrap().unwrap();
    assert_eq!(
        (found.path, found.source),
        (path, LocationSource::DataFolder)
    );
    assert!(locations::resolve_sandbox(None, &data).unwrap().is_none());
}
#[test]
fn todo_host_state_fill_missing() {
    if isolated("todo_host_state_fill_missing").is_some() {
        return;
    }
    let root = cwd();
    let data = root.join("data");
    let path = root.join("recorded");
    file(&path);
    pointer(&data, &path);
    let mut sandbox = None;
    let found = locations::fill_sandbox(&mut sandbox, false, &data)
        .unwrap()
        .unwrap();
    assert_eq!(sandbox, Some(path.clone()));
    assert_eq!(found.path, path);
}
#[test]
fn todo_host_state_fill_explicit_kept() {
    if isolated("todo_host_state_fill_explicit_kept").is_some() {
        return;
    }
    let data = cwd().join("data");
    file(&data.join("sandbox.json"));
    let explicit = cwd().join("explicit");
    let mut sandbox = Some(explicit.clone());
    let found = locations::fill_sandbox(&mut sandbox, false, &data).unwrap();
    assert!(found.is_none());
    assert_eq!(sandbox, Some(explicit));
}
#[test]
fn todo_host_state_fill_project_kept() {
    if isolated("todo_host_state_fill_project_kept").is_some() {
        return;
    }
    let data = cwd().join("data");
    file(&data.join("sandbox.json"));
    let mut sandbox = None;
    let found = locations::fill_sandbox(&mut sandbox, true, &data).unwrap();
    assert!(found.is_none());
    assert!(sandbox.is_none());
}
#[test]
fn todo_host_state_recorded_root_and_presence() {
    let temp = tempfile::Builder::new()
        .prefix("wefton 空間 ")
        .tempdir()
        .unwrap();
    println!("{}", temp.path().display());
    let root = temp.path();
    let mut p = PointerRecord {
        data_dir: root.join("a/../data"),
        sandbox: Some(root.join("sandbox")),
    };
    assert!(locations::is_recorded_sandbox(&p, &root.join("data")));
    assert!(!locations::is_recorded_sandbox(&p, &root.join("other")));
    #[cfg(windows)]
    assert!(locations::is_recorded_sandbox(&p, &root.join("DATA")));
    p.sandbox = None;
    assert!(!locations::is_recorded_sandbox(&p, &root.join("data")));
}
#[test]
fn todo_host_state_sandbox_pointer_read_failed() {
    if isolated("todo_host_state_sandbox_pointer_read_failed").is_some() {
        return;
    }
    let data = cwd().join("data");
    let candidate = data.join("sandbox.json");
    file(&candidate);
    let p = locations::pointer_file();
    for case in 0..3 {
        if case == 1 {
            std::fs::write(&p, b"{").unwrap();
        } else if case == 2 {
            let _ = std::fs::remove_file(&p);
            std::fs::create_dir(&p).unwrap();
        }
        let before = snapshot(&cwd());
        let result = locations::resolve_sandbox(None, &data);
        // A broken pointer file refuses; an absent one falls back to the folder.
        if case != 0 {
            assert!(result.is_err());
            continue;
        }
        let result = result.unwrap();
        assert!(result.is_some());
        let found = result.unwrap();
        assert_eq!(
            (found.path, found.source),
            (candidate.clone(), LocationSource::DataFolder)
        );
        assert_eq!(snapshot(&cwd()), before);
    }
}
#[test]
fn todo_host_state_fill_no_candidate() {
    if isolated("todo_host_state_fill_no_candidate").is_some() {
        return;
    }
    let mut sandbox = None;
    let found = locations::fill_sandbox(&mut sandbox, false, &cwd().join("data")).unwrap();
    assert!(found.is_none());
    assert!(sandbox.is_none());
}

fn snapshot(root: &Path) -> Vec<(PathBuf, String)> {
    fn visit(root: &Path, path: &Path, out: &mut Vec<(PathBuf, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(Result::unwrap)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            let value = if meta.file_type().is_symlink() {
                format!("link:{:?}", std::fs::read_link(&p).unwrap())
            } else if meta.is_dir() {
                "dir".to_string()
            } else {
                format!("file:{:?}", std::fs::read(&p).unwrap())
            };
            out.push((p.strip_prefix(root).unwrap().to_path_buf(), value));
            if meta.is_dir() {
                visit(root, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out
}
#[test]
fn todo_host_state_private_path_boundary() {
    let temp = tempfile::Builder::new()
        .prefix("wefton 空間 ")
        .tempdir()
        .unwrap();
    println!("{}", temp.path().display());
    let missing_root = temp.path().join("missing-root");
    let before = snapshot(temp.path());
    let result = setup::private_state_path(&missing_root, &missing_root.join("child")).unwrap();
    assert_eq!(result, missing_root.join("child"));
    assert_eq!(snapshot(temp.path()), before);
    let root = temp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let before = snapshot(temp.path());
    let result = setup::private_state_path(&root, &root.join("missing/view.json")).unwrap();
    assert_eq!(result, root.join("missing/view.json"));
    assert_eq!(snapshot(temp.path()), before);
    let before = snapshot(temp.path());
    assert!(setup::private_state_path(&root, &temp.path().join("outside")).is_err());
    assert_eq!(snapshot(temp.path()), before);
    #[cfg(windows)]
    {
        let verbatim_root = std::fs::canonicalize(&root).unwrap();
        let before = snapshot(temp.path());
        let result = setup::private_state_path(&verbatim_root, &root.join("view.json")).unwrap();
        assert_eq!(result, root.join("view.json"));
        assert_eq!(snapshot(temp.path()), before);
        let reserved = root.join("NUL.txt");
        let before = snapshot(temp.path());
        let result = setup::private_state_path(&root, &reserved).unwrap();
        assert!(result.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(snapshot(temp.path()), before);
        let mut long = root.clone();
        while long.as_os_str().len() < 280 {
            long.push("long-directory-name");
        }
        long.push("view.json");
        let before = snapshot(temp.path());
        let result = setup::private_state_path(&root, &long).unwrap();
        assert!(result.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(snapshot(temp.path()), before);
    }
    let ordinary = root.join("file");
    file(&ordinary);
    let before = snapshot(temp.path());
    assert!(setup::private_state_path(&root, &ordinary.join("child")).is_err());
    assert_eq!(snapshot(temp.path()), before);
    #[cfg(unix)]
    {
        let alias = temp.path().join("alias");
        crate::link_fixture::fixture_link(
            &root,
            &alias,
            wefton_host_state::fs_boundary::LinkKind::Directory,
        )
        .unwrap();
        let before = snapshot(temp.path());
        let result = setup::private_state_path(&alias, &alias.join("new/view"));
        assert!(result.is_ok());
        let result = result.unwrap();
        assert_eq!(result, root.join("new/view"));
        assert_eq!(snapshot(temp.path()), before);
        let link = root.join("link");
        crate::link_fixture::fixture_link(
            temp.path(),
            &link,
            wefton_host_state::fs_boundary::LinkKind::Directory,
        )
        .unwrap();
        let before = snapshot(temp.path());
        assert!(setup::private_state_path(&root, &link.join("child")).is_err());
        assert_eq!(snapshot(temp.path()), before);
        let before = snapshot(temp.path());
        assert!(setup::private_state_path(&root, &link).is_err());
        assert_eq!(snapshot(temp.path()), before);
    }
}
#[test]
fn todo_host_state_private_path_read_failed() {
    let temp = tempfile::Builder::new()
        .prefix("wefton 空間 ")
        .tempdir()
        .unwrap();
    println!("{}", temp.path().display());
    let path = temp.path().join("file");
    file(&path);
    let before = snapshot(temp.path());
    assert!(setup::private_state_path(temp.path(), &path.join("child")).is_err());
    assert_eq!(snapshot(temp.path()), before);
}
#[test]
fn todo_host_state_validate_view_secrets() {
    let mut view = SetupViewState {
        version: 1,
        screen: SetupScreen::Welcome,
        index: 0,
        lang: SetupLanguage::En,
        answers: BTreeMap::new(),
    };
    view.answers
        .insert("sk-key-name".into(), SetupAnswer::Flag(true));
    assert!(setup::validate_setup_view(&view).is_ok());
    view.index = 1000;
    view.lang = SetupLanguage::ZhTw;
    view.screen = SetupScreen::Setting;
    view.answers
        .insert("model".into(), SetupAnswer::Text("normal".into()));
    view.answers.insert(
        "loginRuntimes".into(),
        SetupAnswer::List(vec!["runtime".into()]),
    );
    let original = view.clone();
    assert!(setup::validate_setup_view(&view).is_ok());
    assert_eq!(view, original);
    for screen in [
        SetupScreen::Welcome,
        SetupScreen::Agents,
        SetupScreen::Environment,
        SetupScreen::Skills,
        SetupScreen::Login,
        SetupScreen::Defaults,
        SetupScreen::Setting,
        SetupScreen::Review,
    ] {
        view.screen = screen;
        assert!(setup::validate_setup_view(&view).is_ok());
    }
    view.index = 1001;
    assert!(setup::validate_setup_view(&view).is_err());
    view.index = 0;
    let sentinel = "sk-secretSENTINEL";
    for answer in [
        SetupAnswer::Text(sentinel.into()),
        SetupAnswer::List(vec!["safe".into(), sentinel.into()]),
    ] {
        view.answers.insert("model".into(), answer);
        let original = view.clone();
        let result = setup::validate_setup_view(&view);
        assert!(result.is_err());
        assert_eq!(view, original);
        let error = result.unwrap_err();
        assert!(!format!("{error:?}").contains(sentinel));
    }
}
