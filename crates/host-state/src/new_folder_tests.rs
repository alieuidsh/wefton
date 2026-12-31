use super::{Target, prepare};
use std::path::Path;

/// Plants a link at `link` that points to the folder `to` (a junction on Windows).
pub(crate) fn plant_link(link: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "junction fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn reason(error: &wefton_foundation::core_error::WeftonError) -> &str {
    match &error.details["reason"] {
        wefton_foundation::core_error::JsonValue::String(reason) => reason,
        other => panic!("reason is not text: {other:?}"),
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn missing_target_is_created_private_and_alone() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("sentinel"), b"keep").unwrap();
    let path = temp.path().join("out");
    assert_eq!(prepare(&path).unwrap(), Target::Created(path.clone()));
    assert!(std::fs::symlink_metadata(&path).unwrap().is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    #[cfg(windows)]
    {
        let file = crate::fs_identity::open_no_follow(&path).unwrap();
        crate::file_credential_store::verify_ancestor_access(&file, &path, true).unwrap();
        // Owned by the current user and holding exactly the private entries a new data
        // folder gets.
        let user = crate::file_credential_store::current_sid()
            .unwrap()
            .as_bytes()
            .to_vec();
        let (owner, entries) = crate::folder_access::read_folder(&file).unwrap();
        assert_eq!(owner, user);
        assert_eq!(
            entries,
            Some(crate::folder_access::private_folder_entries(&user))
        );
    }
    assert_eq!(names(temp.path()), ["out", "sentinel"]);
}

#[test]
fn existing_real_folder_is_used_as_it_is() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("kept"), b"keep").unwrap();
    assert_eq!(prepare(temp.path()).unwrap(), Target::Existing);
    assert_eq!(names(temp.path()), ["kept"]);
}

#[test]
fn missing_parent_is_refused_and_nothing_is_created() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("missing");
    let error = prepare(&parent.join("out")).unwrap_err();
    assert_eq!(reason(&error), "target_parent_missing");
    assert!(
        error.message.contains(&parent.display().to_string()) && error.message.contains(" / "),
        "{}",
        error.message
    );
    assert!(!parent.exists());
}

#[test]
fn file_at_the_target_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("out");
    std::fs::write(&path, b"file").unwrap();
    assert_eq!(reason(&prepare(&path).unwrap_err()), "target_not_folder");
}

#[test]
fn planted_link_at_the_target_is_refused_and_its_target_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let path = temp.path().join("out");
    plant_link(&path, &outside);
    let error = prepare(&path).unwrap_err();
    assert_eq!(reason(&error), "target_is_link", "{}", error.message);
    assert!(names(&outside).is_empty());
}

#[test]
fn dangling_link_at_the_target_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let gone = temp.path().join("gone");
    std::fs::create_dir(&gone).unwrap();
    let path = temp.path().join("out");
    plant_link(&path, &gone);
    std::fs::remove_dir(&gone).unwrap();
    assert_eq!(reason(&prepare(&path).unwrap_err()), "target_is_link");
    assert!(!gone.exists(), "nothing was created through the link");
}

/// The creation step itself refuses any entry that appears at the path after the checks in
/// `prepare`: a folder, a file or a link. Nothing is created through the link.
#[test]
fn creation_refuses_an_entry_that_appeared_after_the_check() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let folder = temp.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, b"file").unwrap();
    let link = temp.path().join("link");
    plant_link(&link, &outside);
    for path in [&folder, &file, &link] {
        let error = super::create(temp.path(), path).unwrap_err();
        assert_eq!(reason(&error), "target_changed", "{}", error.message);
    }
    assert!(names(&outside).is_empty());
    assert!(names(&folder).is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"file");
}
