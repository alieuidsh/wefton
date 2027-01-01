use super::*;

pub(crate) fn plant_link(target: &Path, link: &Path, is_dir: bool) -> Result<(), WeftonError> {
    if is_dir {
        return link_fixture::security_redirect(target, link).map(|_| ());
    }
    link_fixture::fixture_link(target, link, LinkKind::File(FileFallback::FailClosed)).map(|_| ())
}

pub(crate) fn assert_copied_link(path: &Path, target: &str) {
    let observed = read_link(path).expect("copy link target");
    assert!(is_link(
        &path.symlink_metadata().expect("copy link metadata")
    ));
    if cfg!(windows) && observed.is_absolute() {
        assert!(
            path.is_dir(),
            "a copied file link must use a relative target"
        );
        let expected = path.parent().expect("link parent").join(target);
        assert_eq!(
            std::fs::canonicalize(observed).expect("absolute link target"),
            std::fs::canonicalize(expected).expect("expected copy target")
        );
    } else {
        assert_eq!(observed.as_os_str(), std::ffi::OsStr::new(target));
    }
}

#[cfg(unix)]
pub(crate) fn assert_skipped_file_link(
    _copy: &ReviewCopy,
    name: &str,
    _target: &str,
    _bytes: &[u8],
) {
    panic!("unexpected skipped file link: {name}");
}

#[cfg(windows)]
pub(crate) fn assert_skipped_file_link(copy: &ReviewCopy, name: &str, target: &str, bytes: &[u8]) {
    assert!(copy.skipped_symlinks.iter().any(|entry| entry == name));
    assert_eq!(
        copy.dir.join(name).symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(
        std::fs::read(copy.dir.join(target)).expect("ordinary target copied"),
        bytes
    );
}

pub(crate) fn symlink_privilege_available() -> bool {
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(symlink_privilege_probe)
    }
}

#[cfg(windows)]
fn symlink_privilege_probe() -> bool {
    let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
    std::fs::create_dir(&base).expect("create symlink probe directory");
    std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
    std::fs::create_dir(base.join("target-dir")).expect("create symlink probe target directory");
    let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
        .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
    std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
    match result {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("unexpected symlink probe failure: {error}"),
    }
}

#[cfg(windows)]
pub(crate) fn plant_junction(target: &Path, link: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("mklink /J failed: {status}")))
    }
}

pub(crate) fn remove_dir_link(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::fs::remove_dir(path)
    }
    #[cfg(unix)]
    {
        std::fs::remove_file(path)
    }
}

pub(crate) fn probe_copy(dir: PathBuf, tmp: PathBuf) -> ReviewCopy {
    ReviewCopy {
        dir,
        tmp_dir: tmp,
        root_dir: PathBuf::new(),
        isolation: wefton_review::review_isolation::ReviewIsolation {
            directories: Vec::new(),
            source: PathBuf::new(),
            source_identity: wefton_state_ports::filesystem::EntryIdentity {
                device: 0,
                inode: 0,
                birth_time: SystemTime::UNIX_EPOCH,
                kind: wefton_state_ports::filesystem::EntryKind::Directory,
            },
            mount: None,
        },
        created_at: SystemTime::UNIX_EPOCH,
        skipped_symlinks: Vec::new(),
        left_out: Vec::new(),
        omitted: None,
        copied_bytes: 0,
        reviewer_agent_id: String::new(),
        report_revision: 0,
        patch_base: None,
    }
}

pub(crate) fn read_link_text(path: &Path) -> String {
    std::fs::read_link(path)
        .expect("test read link")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn fake_attachment_uses_js_field() {
    let state = make_state();
    let copy = probe_copy(PathBuf::from("copy"), PathBuf::from("scratch"));
    extra::attach(&state, "fixture-task", &copy);
    let Some(JsonValue::Object(fields)) = task_review_copy(&state, "fixture-task") else {
        panic!("fixture reviewCopy is missing");
    };
    assert_eq!(
        fields.get("dir"),
        Some(&JsonValue::String("copy".to_string()))
    );
}
