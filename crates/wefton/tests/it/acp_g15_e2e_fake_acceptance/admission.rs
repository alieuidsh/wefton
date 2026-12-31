use super::*;
#[test]
fn real_iso_login_alias_and_missing_leaf_are_checked() {
    if !super::nested_bwrap_available() {
        return;
    }
    use std::os::unix::fs::symlink;
    let f = AddFixture::new();
    f.admit();
    for (name, target, leaf) in [
        ("alias", f.home.join(".demo"), ""),
        ("indirect", f.data.clone(), "/new"),
        ("outside", f.dir.clone(), "/new"),
    ] {
        symlink(target, f.home.join(name)).unwrap();
        let m = DEMO
            .replace("unverified.demo", "unverified.second")
            .replace("~/.demo", &format!("~/{name}{leaf}"));
        let o = f.add(&m);
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("login"),
            "{o:?}"
        );
    }
}
#[test]
fn real_iso_audit_corruption_cannot_be_erased() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    let audit = f.data.join("community-audit.jsonl");
    let mut bytes = fs::read(&audit).unwrap();
    bytes.push(255);
    fs::write(&audit, &bytes).unwrap();
    let o = f.call(&[
        "runtime",
        "community",
        "remove",
        "--runtime",
        "unverified.demo",
    ]);
    assert!(!o.status.success(), "{o:?}");
    assert_eq!(fs::read(audit).unwrap(), bytes);
}
#[test]
fn reserved_env_refused() {
    let f = AddFixture::new();
    let output = f.add(&DEMO.replacen("in_place", "hands_on_host", 1));
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("community_hands_on_host"),
        "{output:?}"
    );
    for key in ["WEFTON_FAKE_ACP_SCENARIO", "wefton_invalid"] {
        let f = AddFixture::new();
        let o = f.add(&DEMO.replacen("\"env\": {}", &format!("\"env\": {{\"{key}\":\"ok\"}}"), 1));
        assert!(!o.status.success(), "{o:?}");
        assert!(!f.data.join("community-admissions.json").exists());
    }
}
#[test]
fn real_iso_list_revalidates_installation_identity() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    for (p, reason) in [
        (f.dir.join("demo"), "runtime_binary_changed"),
        (f.dir.join("demo.bundle"), "runtime_binary_changed"),
        (
            f.data.join("runtimes/community/demo.json"),
            "community_manifest_changed",
        ),
        (
            f.data.join("runtimes/registry.json"),
            "selected_launch_unverified",
        ),
    ] {
        let before = fs::read(&p).unwrap();
        let mut after = before.clone();
        after.push(b'x');
        fs::write(&p, after).unwrap();
        let o = f.call(&["runtime", "community", "list"]);
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains(reason),
            "{o:?}"
        );
        fs::write(p, before).unwrap();
    }
    fs::remove_file(f.data.join("runtimes/registry.json")).unwrap();
    let o = f.call(&["runtime", "community", "list"]);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("selected_launch_unverified")
    );
}

#[test]
fn real_iso_interrupted_publication_recovers_each_prefix() {
    if !super::nested_bwrap_available() {
        return;
    }
    use wefton_transports::acp_manifest::publication::Publication;
    let f = AddFixture::new();
    f.admit();
    let paths = [
        "community-admissions.json",
        "runtimes/community/demo.json",
        "community-audit.jsonl",
        "runtimes/registry.json",
    ]
    .map(|p| f.data.join(p));
    let read = || paths.each_ref().map(|p| fs::read(p).unwrap());
    let before = read();
    for n in 1..=paths.len() {
        let tx = Publication::begin(&f.data, "unverified.demo").unwrap();
        for path in &paths[..n] {
            fs::write(path, b"interrupted").unwrap();
        }
        drop(tx);
        let o = f.call(&["runtime", "community", "list"]);
        assert!(o.status.success(), "{o:?}");
        assert_eq!(before, read());
        assert!(!f.data.join(".community-undo.json").exists());
    }
    // An interrupted removal deletes the manifest. Replay must recreate it.
    let tx = Publication::begin(&f.data, "unverified.demo").unwrap();
    tx.update("unverified.demo", None).unwrap();
    assert!(!paths[1].exists());
    drop(tx);
    assert!(f.call(&["runtime", "community", "list"]).status.success());
    assert_eq!(before, read());
    let mut old: Value = serde_json::from_slice(&before[0]).unwrap();
    old[0].as_object_mut().unwrap().remove("binary_path");
    fs::write(&paths[0], old.to_string()).unwrap();
    assert!(!f.call(&["runtime", "community", "list"]).status.success());
    f.admit();
    assert!(read()[2].starts_with(&before[2]));
}

#[test]
fn real_iso_reserved_login_roots_refuse_admission() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    for name in [
        "logins",
        ".cargo",
        ".codex",
        ".ssh",
        "auth",
        "credentials",
        "credentials.json",
        ".credentials.json",
        "secret.key",
        "secrets.env",
        "audit.jsonl",
        "audit.log",
        "audit-segments.json",
    ] {
        fs::create_dir(f.home.join(name)).unwrap();
        for suffix in ["", "/child"] {
            let o = f.add(&DEMO.replace("~/.demo", &format!("~/{name}{suffix}")));
            assert!(
                !o.status.success()
                    && String::from_utf8_lossy(&o.stderr).contains("community_login_reserved"),
                "{name} {o:?}"
            );
            assert!(!f.data.join("community-admissions.json").exists());
        }
    }
    fs::remove_dir(f.home.join("secret.key")).unwrap();
    fs::write(f.home.join("secret.key"), "synthetic").unwrap();
    f.admit();
}
#[test]
fn pinned_file_layout_is_checked() {
    let f = AddFixture::new();
    fs::create_dir(f.dir.join("assets")).unwrap();
    fs::write(f.dir.join("assets/demo.bundle"), "bundle").unwrap();
    for name in ["assets/demo.bundle", "acp", "codex", "candidate"] {
        fs::write(f.dir.join(name), "bundle").unwrap();
        let o = f.add(&DEMO.replace("demo.bundle", name));
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("bad_pinned_file"),
            "{name} {o:?}"
        );
        assert!(!f.data.join("community-admissions.json").exists());
    }
}
#[test]
fn binary_must_be_executable() {
    use std::os::unix::fs::PermissionsExt;
    let f = AddFixture::new();
    fs::set_permissions(f.dir.join("demo"), fs::Permissions::from_mode(0o600)).unwrap();
    let o = f.add(DEMO);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("runtime_binary_changed"),
        "{o:?}"
    );
    assert!(!f.data.join("community-admissions.json").exists());
}
#[test]
fn real_iso_two_stale_recover_in_either_order() {
    if !super::nested_bwrap_available() {
        return;
    }
    for legacy in [false, true] {
        for reverse in [false, true] {
            let f = AddFixture::new();
            let other = DEMO
                .replace("unverified.demo", "unverified.other")
                .replace("~/.demo", "~/.other");
            f.admit();
            let o = f.add(&other);
            assert!(o.status.success(), "{o:?}");
            let audit = f.data.join("community-audit.jsonl");
            let before = fs::read(&audit).unwrap();
            let store = f.data.join("community-admissions.json");
            let mut rows: Vec<Value> = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
            for row in &mut rows {
                if legacy {
                    row.as_object_mut().unwrap().remove("binary_path");
                }
            }
            fs::write(&store, serde_json::to_vec(&rows).unwrap()).unwrap();
            use std::io::Write;
            fs::OpenOptions::new()
                .append(true)
                .open(f.dir.join("demo"))
                .unwrap()
                .write_all(b"x")
                .unwrap();
            let (first, second) = if reverse {
                (&other[..], "unverified.demo")
            } else {
                (DEMO, "unverified.other")
            };
            let o = f.add(first);
            assert!(o.status.success(), "{o:?}");
            let o = f.call(&["runtime", "community", "remove", "--runtime", second]);
            assert!(o.status.success(), "{o:?}");
            assert!(fs::read(audit).unwrap().starts_with(&before));
            assert!(f.call(&["runtime", "community", "list"]).status.success());
        }
    }
}

pub(super) struct AddFixture {
    human: bool,
    _temp: tempfile::TempDir,
    pub(super) dir: std::path::PathBuf,
    pub(super) home: std::path::PathBuf,
    pub(super) data: std::path::PathBuf,
}
impl AddFixture {
    pub(super) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_owned();
        let home = dir.join("home");
        let data = dir.join("data");
        for p in [&home, &data, &home.join(".demo")] {
            fs::create_dir(p).unwrap();
        }
        fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), dir.join("demo")).unwrap();
        fs::write(dir.join("demo.bundle"), "bundle").unwrap();
        Self {
            human: false,
            _temp: temp,
            dir,
            home,
            data,
        }
    }
    fn call(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = wefton_testkit::command_from(
            std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into()),
        );
        cmd.env_clear();
        cmd.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.dir)
            .args(args)
            .args(
                (args != ["status"] && args.first() != Some(&"doctor"))
                    .then_some(["--actor", "human:tester"])
                    .into_iter()
                    .flatten(),
            )
            .args((!self.human).then_some("--json"))
            .arg("--data-dir")
            .arg(&self.data);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        super::super::harness::ext::run_command_timeout(
            &mut cmd,
            deadlines::outer(deadlines::REVIEWED_MS),
        )
        .unwrap()
    }
    pub(super) fn add(&self, m: &str) -> std::process::Output {
        let bin = self.dir.join("demo");
        let path = self.dir.join("demo.json");
        fs::write(&path, m).unwrap();
        self.call(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            path.to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &digest_bytes(&fs::read(&bin).unwrap()),
            "--accept-unverified",
        ])
    }
    fn admit(&self) {
        let o = self.add(DEMO);
        assert!(o.status.success(), "{o:?}");
    }
}

#[test]
fn real_iso_human_output_labels_community_runtime() {
    if !super::nested_bwrap_available() {
        return;
    }
    let mut f = AddFixture::new();
    f.human = true;
    for o in [
        f.add(DEMO),
        f.call(&["runtime", "community", "list"]),
        f.call(&[
            "runtime",
            "community",
            "remove",
            "--runtime",
            "unverified.demo",
        ]),
    ] {
        let text = String::from_utf8_lossy(&o.stdout);
        assert!(
            o.status.success() && text.contains("community") && text.contains("社群（未驗證）"),
            "{o:?}"
        );
    }
}
#[test]
fn real_iso_login_presence_is_checked_live() {
    if !super::nested_bwrap_available() {
        return;
    }
    for (kind, name, want) in [
        ("file_exists", "ready", "not_logged_in"),
        ("env_present", "NOT_SET", "not_logged_in"),
        ("env_present", "HOME", "ok"),
    ] {
        let f = AddFixture::new();
        let mut m: Value = serde_json::from_str(DEMO).unwrap();
        m["login"]["check"] = serde_json::json!({"kind":kind,"command":name,"args":[]});
        let o = f.add(&m.to_string());
        assert!(o.status.success(), "{o:?}");
        let status = || {
            let o = f.call(&["status"]);
            assert!(o.status.success(), "{o:?}");
            serde_json::from_slice::<Value>(&o.stdout).unwrap()["runtime_admissions"][0].clone()
        };
        assert_eq!(status()["login_health"], want);
        if kind == "file_exists" {
            fs::write(f.home.join(".demo/ready"), "synthetic").unwrap();
            assert_eq!(status()["login_health"], "not_logged_in");
            fs::write(
                f.data.join("logins/community/unverified.demo/ready"),
                "synthetic",
            )
            .unwrap();
            assert_eq!(status()["login_health"], "ok");
        }
    }
}

#[test]
fn real_iso_doctor_shows_manifest_sign_in_hint() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    let mut m: Value = serde_json::from_str(DEMO).unwrap();
    m["login"]["check"]["kind"] = "acp_auth".into();
    let o = f.add(&m.to_string());
    assert!(o.status.success(), "{o:?}");
    fs::write(
        f.data.join("context.json"),
        r#"{"answers":{"runtime":"unverified.demo"}}"#,
    )
    .unwrap();
    let o = f.call(&["doctor", "--no-canary"]);
    let report = serde_json::from_slice::<Value>(&o.stdout).unwrap();
    assert!(
        report["human_steps"]
            .to_string()
            .contains("Run demo login."),
        "{report}"
    );
}

#[test]
fn real_iso_unavailable_peer_keeps_warnings_without_admission_fields() {
    if !super::nested_bwrap_available() {
        return;
    }
    let mut f = AddFixture::new();
    f.admit();
    fs::create_dir(f.home.join(".peer")).unwrap();
    fs::copy(f.dir.join("demo"), f.dir.join("wefton-fake-acp")).unwrap();
    paths::add_peer(&f.dir, true, |args| f.call(args));
    fs::write(f.dir.join("peer"), "stale").unwrap();
    let list = ["runtime", "community", "list"];
    let output = f.call(&list);
    assert!(output.status.success(), "{output:?}");
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|r| r["runtime_id"] == "unverified.demo"
                && r["executable_sha256_prefix"].is_string())
    );
    let stale = rows
        .iter()
        .find(|r| r["runtime_id"] == "unverified.peer")
        .unwrap();
    assert_eq!(stale["ready"], false);
    assert_eq!(stale["reason"], "runtime_binary_changed");
    assert_eq!(stale["runtime_tier"], "community");
    for key in ["warning_en", "warning_zh_tw"] {
        assert!(stale[key].as_str().is_some_and(|v| !v.is_empty()));
    }
    for key in [
        "executable_sha256_prefix",
        "version",
        "actor",
        "admission",
        "runtime_admission",
        "admitted_at",
    ] {
        assert!(stale.get(key).is_none(), "{stale}");
    }
    f.human = true;
    let output = f.call(&list);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stale = stdout
        .lines()
        .find(|line| line.contains("unverified.peer"))
        .unwrap();
    assert!(
        stale.contains("community") && stale.contains("社群（未驗證）"),
        "{stale}"
    );
}

fn login(f: &AddFixture, import: Option<&Path>) -> std::process::Output {
    let mut args = vec![
        "runtime",
        "community",
        "login",
        "--runtime",
        "unverified.demo",
    ];
    if let Some(p) = import {
        args.extend(["--import", p.to_str().unwrap()]);
    }
    f.call(&args)
}
#[test]
fn real_iso_sign_in_keeps_declared_paths_inside_sandbox() {
    if !super::nested_bwrap_available() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    for rel in [
        ".local/bin",
        ".config/autostart",
        ".config/systemd/user",
        ".claude",
    ] {
        let f = AddFixture::new();
        let host = f.home.join(rel);
        fs::create_dir_all(&host).unwrap();
        let mut manifest: Value =
            serde_json::from_str(&DEMO.replace("~/.demo", &format!("~/{rel}"))).unwrap();
        manifest["login"]["linux"]["env"] = serde_json::json!({"DEMO_GUEST":rel});
        let o = f.add(&manifest.to_string());
        assert!(o.status.success(), "{o:?}");
        let store = f.data.join("logins/community/unverified.demo");
        if rel == ".local/bin" {
            // An older admission has no store until explicit sign-in.
            fs::remove_dir(&store).unwrap();
        }
        let o = login(&f, None);
        assert!(o.status.success(), "{o:?}");
        assert_eq!(
            fs::metadata(&store).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(store.join("signed-in")).unwrap(),
            "fixture"
        );
        assert_eq!(fs::read_dir(host).unwrap().count(), 0);
    }
}

fn assert_import_refused(f: &AddFixture, source: &Path, path: &Path, cause: &str, zh: &str) {
    let o = login(f, Some(source));
    let error = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{o:?}");
    assert_eq!(error.lines().count(), 1, "{error}");
    for part in [
        "community_import_refused",
        &path.display().to_string(),
        cause,
        zh,
    ] {
        assert!(error.contains(part), "missing {part:?} in {error}");
    }
}

#[test]
fn real_iso_explicit_import_refuses_links_special_files_limits_and_reserved_paths() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    let source = f.home.join(".demo");
    fs::write(source.join("ready"), "fixture").unwrap();
    let store = f.data.join("logins/community/unverified.demo");
    let refused = |p: &Path, path: &Path, cause: &str, zh: &str| {
        assert_import_refused(&f, p, path, cause, zh);
        assert!(!store.join("ready").exists());
    };
    for name in [
        ".ssh",
        ".aws",
        ".codex",
        ".claude",
        ".local/bin",
        ".config/systemd/user",
        ".config/autostart",
    ] {
        let p = f.home.join(name);
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("ready"), "reserved").unwrap();
        if name == ".claude" {
            refused(&p, &p, "red-list", "紅名單");
        } else {
            refused(&p, &p, "reserved path", "保留路徑");
        }
    }
    let alias = f.home.join("alias");
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    refused(&alias, &alias, "Symbolic links", "符號連結");
    let rules = f.data.join("red-list.txt");
    fs::write(&rules, format!("{}/**\n", source.display())).unwrap();
    refused(&source, &source, "red-list", "紅名單");
    fs::remove_file(rules).unwrap();
    let bad = source.join("bad");
    std::os::unix::fs::symlink("ready", &bad).unwrap();
    refused(&source, &bad, "Symbolic links", "符號連結");
    fs::remove_file(&bad).unwrap();
    fs::hard_link(source.join("ready"), &bad).unwrap();
    refused(&source, &source, "Hard links", "硬連結");
    fs::remove_file(&bad).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(&bad).unwrap();
    refused(&source, &bad, "Special files", "特殊檔案");
    fs::remove_file(&bad).unwrap();
    fs::File::create(&bad)
        .unwrap()
        .set_len(17 * 1024 * 1024)
        .unwrap();
    refused(&source, &bad, "16 MiB", "匯入總量");
    fs::remove_file(&bad).unwrap();
    for i in 0..256 {
        fs::write(source.join(i.to_string()), "").unwrap();
    }
    refused(&source, &source, "256 entries", "項目");
    for i in 0..256 {
        fs::remove_file(source.join(i.to_string())).unwrap();
    }
    let o = login(&f, Some(&source));
    assert!(o.status.success(), "{o:?}");
    assert_eq!(fs::read_to_string(store.join("ready")).unwrap(), "fixture");
}

#[test]
fn real_iso_removing_community_runtime_clears_store_before_readmission() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    let store = f.data.join("logins/community/unverified.demo");
    fs::create_dir(store.join("nested")).unwrap();
    fs::write(store.join("nested/ready"), "fixture").unwrap();
    let original = f.home.join(".demo/original");
    fs::write(&original, "host").unwrap();
    std::os::unix::fs::symlink(original.parent().unwrap(), store.join("alias")).unwrap();
    let out = f.call(&[
        "runtime",
        "community",
        "remove",
        "--runtime",
        "unverified.demo",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert!(!store.try_exists().unwrap());
    assert_eq!(fs::read_to_string(original).unwrap(), "host");
    f.admit();
    assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
}

#[test]
fn real_iso_import_names_the_conflicting_store_entry_before_replacing_files() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    let source = f.home.join(".demo");
    let store = f.data.join("logins/community/unverified.demo");
    assert_import_refused(&f, &source, &source, "empty", "空的");
    fs::create_dir(source.join("cfg")).unwrap();
    fs::write(source.join("ready"), "original").unwrap();
    let o = login(&f, Some(&source));
    assert!(o.status.success(), "{o:?}");
    fs::write(source.join("ready"), "changed").unwrap();
    let conflict = store.join("cfg");
    assert_import_refused(&f, &source, &conflict, "already exists", "已有同名子目錄");
    fs::remove_dir(&conflict).unwrap();
    std::os::unix::fs::symlink(&source, &conflict).unwrap();
    assert_import_refused(&f, &source, &conflict, "Symbolic links", "符號連結");
    assert_eq!(fs::read_to_string(store.join("ready")).unwrap(), "original");
}

#[test]
fn real_iso_import_refuses_excessive_depth_and_escapes_newlines() {
    if !super::nested_bwrap_available() {
        return;
    }
    let f = AddFixture::new();
    f.admit();
    let source = f.home.join(".demo");
    let bad = source.join("line\nbreak");
    fs::write(&bad, "fixture").unwrap();
    assert_import_refused(
        &f,
        &source,
        &source.join(r"line\nbreak"),
        "control characters",
        "控制字元",
    );
    fs::remove_file(bad).unwrap();
    let deep = source.join("a/".repeat(17).trim_end_matches('/'));
    fs::create_dir_all(&deep).unwrap();
    assert_import_refused(&f, &source, &deep, "16 directory levels", "目錄深度");
}
