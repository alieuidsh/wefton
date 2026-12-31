use super::*;
use std::cell::RefCell;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

type Hook = (&'static str, Box<dyn FnOnce()>);
thread_local! {
    static BEFORE: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(crate) fn run(point: &str) {
    let hook = BEFORE.with_borrow_mut(|slot| slot.take_if(|(name, _)| *name == point));
    if let Some((_, hook)) = hook {
        hook();
    }
}

struct Fixture {
    boundary: HostBoundary,
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("root");
        fs::create_dir_all(root.join("parent")).expect("parent");
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).expect("outside");
        fs::write(outside.join("victim"), b"outside").expect("sentinel");
        // Even a transient installation followed by unlink changes the directory time.
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(&outside)
            .expect("open outside")
            .set_modified(std::time::UNIX_EPOCH)
            .expect("timestamp");
        let boundary = acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: crate::fs_identity::checked_path(&root, false)
                .expect("root")
                .identity()
                .expect("id"),
        })
        .expect("boundary");
        Self { boundary, temp }
    }

    fn arm(&self, point: &'static str) {
        let dir = self.temp.path().to_owned();
        BEFORE.set(Some((
            point,
            Box::new(move || {
                let parent = dir.join("root/parent");
                fs::rename(&parent, dir.join("root/moved")).expect("swap out checked parent");
                create_link(&dir.join("outside"), &parent, LinkKind::Junction).expect("junction");
            }),
        )));
    }

    fn verify<T>(&self, result: Result<T, WeftonError>) {
        assert!(BEFORE.take().is_none(), "hook missed");
        let outside = self.temp.path().join("outside");
        assert_eq!(
            fs::read(outside.join("victim")).expect("sentinel"),
            b"outside"
        );
        assert_eq!(fs::read_dir(&outside).expect("list").count(), 1);
        assert_eq!(
            fs::metadata(&outside)
                .expect("metadata")
                .modified()
                .expect("modified"),
            std::time::UNIX_EPOCH
        );
        let error = result.err().expect("must report swap");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EUNSAFE".into()))
        );
    }
}

#[test]
fn create_after_parent_swap_cleans_up() {
    let f = Fixture::new();
    f.arm("create");
    f.verify(
        f.boundary
            .create_file(Path::new("parent/temp"), b"data", 0o600),
    );
    assert_eq!(
        fs::read_dir(f.temp.path().join("root/moved"))
            .expect("list")
            .count(),
        0
    );
}

#[test]
fn private_file_has_owner_only_acl() {
    let f = Fixture::new();
    let _entry = f
        .boundary
        .create_file(Path::new("parent/private"), b"secret", 0o600)
        .expect("create");
    let file = fs::File::open(f.temp.path().join("root/parent/private")).expect("open");
    let sid = crate::file_credential_store::current_sid().expect("current SID");
    crate::file_credential_store::verify_owner_only_for(&file, &sid, 0).expect("private ACL");
}

#[test]
fn private_directory_after_parent_swap_cleans_up() {
    let f = Fixture::new();
    f.arm("create");
    f.verify(
        f.boundary
            .create_private_directory(Path::new("parent/private")),
    );
    assert_eq!(
        fs::read_dir(f.temp.path().join("root/moved"))
            .expect("list")
            .count(),
        0
    );
}

#[test]
fn failed_create_removes_original_even_if_name_changes() {
    let f = Fixture::new();
    let dir = f.temp.path().join("root/parent");
    BEFORE.set(Some((
        "created",
        Box::new(move || {
            fs::rename(dir.join("temp"), dir.join("relocated")).expect("move created");
            fs::write(dir.join("temp"), b"replacement").expect("replacement");
        }),
    )));
    f.verify(
        f.boundary
            .create_file(Path::new("parent/temp"), b"data", 0o600),
    );
    let dir = f.temp.path().join("root/parent");
    assert_eq!(
        fs::read(dir.join("temp")).expect("replacement"),
        b"replacement"
    );
    assert!(!dir.join("relocated").exists());
}

#[test]
fn install_after_parent_swap() {
    let f = Fixture::new();
    let mut source = f
        .boundary
        .create_file(Path::new("source"), b"data", 0o600)
        .expect("source");
    let mut dest = f
        .boundary
        .new_rename_destination(Path::new("parent/new"))
        .expect("dest");
    f.arm("install");
    f.verify(source.rename(dest.as_mut()));
    assert_eq!(
        fs::read(f.temp.path().join("root/source")).expect("source restored"),
        b"data"
    );
}

#[test]
fn install_refuses_a_third_link_and_rolls_back_only_its_own_link() {
    let f = Fixture::new();
    let mut source = f
        .boundary
        .create_file(Path::new("source"), b"data", 0o600)
        .expect("source");
    let mut dest = f
        .boundary
        .new_rename_destination(Path::new("parent/new"))
        .expect("dest");
    let root = f.temp.path().join("root");
    let competing = root.clone();
    BEFORE.set(Some((
        "linked",
        Box::new(move || {
            fs::hard_link(competing.join("source"), competing.join("other")).expect("third link");
        }),
    )));
    f.verify(source.rename(dest.as_mut()));
    assert!(!root.join("parent/new").exists());
    assert_eq!(fs::read(root.join("source")).unwrap(), b"data");
    assert_eq!(fs::read(root.join("other")).unwrap(), b"data");
}

#[test]
fn replace_after_parent_swap() {
    let f = Fixture::new();
    let mut source = f
        .boundary
        .create_file(Path::new("source"), b"data", 0o600)
        .expect("source");
    let mut dest = f
        .boundary
        .create_file(Path::new("parent/victim"), b"old", 0o600)
        .expect("dest");
    f.arm("rename");
    f.verify(source.rename(dest.as_mut()));
    assert_eq!(
        fs::read(f.temp.path().join("root/source")).expect("source restored"),
        b"data"
    );
}

#[test]
fn remove_after_parent_swap() {
    let f = Fixture::new();
    let entry = f
        .boundary
        .create_file(Path::new("parent/victim"), b"data", 0o600)
        .expect("source");
    f.arm("remove");
    f.verify(entry.remove());
}

#[test]
fn directory_create_after_swap_removes_new_directory() {
    let f = Fixture::new();
    f.arm("create");
    f.verify(f.boundary.create_directory(Path::new("parent/new")));
    assert!(!f.temp.path().join("root/moved/new").exists());
}

#[test]
fn read_after_swap_refuses_redirected_name() {
    let f = Fixture::new();
    fs::write(f.temp.path().join("root/parent/victim"), b"original").expect("inside");
    f.arm("read");
    f.verify(f.boundary.read(Path::new("parent/victim")));
}

#[test]
fn write_after_swap_refuses_redirected_name() {
    let f = Fixture::new();
    let mut entry = f
        .boundary
        .create_file(Path::new("parent/victim"), b"orig", 0o600)
        .expect("source");
    f.arm("write");
    f.verify(entry.write(b"new", 0o600));
    assert_eq!(
        fs::read(f.temp.path().join("root/moved/victim")).expect("inside"),
        b"orig"
    );
}

#[test]
fn tree_after_swap_restores_staged_name() {
    let f = Fixture::new();
    fs::create_dir(f.temp.path().join("root/parent/tree")).expect("tree");
    fs::write(f.temp.path().join("root/parent/tree/file"), b"keep").expect("file");
    f.arm("tree");
    f.verify(f.boundary.remove_tree(Path::new("parent/tree")));
    assert_eq!(
        fs::read(f.temp.path().join("root/moved/tree/file")).expect("inside"),
        b"keep"
    );
}

#[test]
fn install_never_replaces_a_late_arrival() {
    let f = Fixture::new();
    let mut source = f
        .boundary
        .create_file(Path::new("source"), b"data", 0o600)
        .expect("source");
    let mut target = f
        .boundary
        .new_rename_destination(Path::new("parent/dest"))
        .expect("target");
    let dest = f.temp.path().join("root/parent/dest");
    let late = dest.clone();
    BEFORE.set(Some((
        "install",
        Box::new(move || fs::write(late, b"other").expect("create competitor")),
    )));
    let error = source.rename(target.as_mut()).expect_err("late competitor");
    assert!(BEFORE.take().is_none());
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("EEXIST".into()))
    );
    assert_eq!(fs::read(dest).expect("dest"), b"other");
    assert_eq!(
        fs::read(f.temp.path().join("root/source")).expect("source"),
        b"data"
    );
}

#[test]
fn failed_boundary_creation_rolls_back_each_new_component() {
    let f = Fixture::new();
    let first = f.temp.path().join("root/parent/first");
    let invalid = first.join("second").join("x".repeat(300));
    assert!(create_filesystem_boundary(&invalid).is_err());
    assert!(!first.exists());
}

#[test]
fn transient_junction_cannot_redirect_removal_even_when_all_checks_see_original() {
    let f = Fixture::new();
    let entry = f
        .boundary
        .create_file(Path::new("parent/victim"), b"inside", 0o600)
        .expect("inside");
    let dir = f.temp.path().to_owned();
    BEFORE.set(Some((
        "remove",
        Box::new(move || {
            let parent = dir.join("root/parent");
            let original = dir.join("root/moved");
            fs::rename(&parent, &original).expect("move");
            create_link(&dir.join("outside"), &parent, LinkKind::Junction).expect("junction");
            BEFORE.set(Some((
                "removed",
                Box::new(move || {
                    fs::remove_dir(&parent).expect("unlink junction");
                    fs::rename(&original, &parent).expect("restore");
                }),
            )));
        }),
    )));
    entry.remove().expect("anchored remove");
    assert!(BEFORE.take().is_none());
    assert!(!f.temp.path().join("root/parent/victim").exists());
    assert_eq!(
        fs::read(f.temp.path().join("outside/victim")).expect("target"),
        b"outside"
    );
}

#[test]
fn tree_removal_unlinks_junction_without_traversing() {
    let f = Fixture::new();
    let dir = f.temp.path();
    create_link(
        &dir.join("outside"),
        &dir.join("root/parent/link"),
        LinkKind::Junction,
    )
    .expect("junction");
    let path = Path::new("parent");
    let id = f.boundary.stat(path).expect("stat").expect("entry");
    f.verify(f.boundary.remove_tree_expect(path, &id));
    f.boundary.remove_tree(path).expect("remove tree");
    assert!(!dir.join("root/parent").exists());
    assert_eq!(
        fs::read(dir.join("outside/victim")).expect("target"),
        b"outside"
    );
}

#[test]
fn failed_create_removes_readonly_original_but_preserves_replacement() {
    let f = Fixture::new();
    let dir = f.temp.path().join("root/parent");
    let temp = dir.join("temp");
    let moved = dir.join("moved");
    let original = moved.clone();
    BEFORE.set(Some((
        "created",
        Box::new(move || {
            fs::rename(&temp, &original).expect("move created");
            let mut permissions = fs::metadata(&original).expect("original").permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&original, permissions).expect("mark read-only");
            fs::write(temp, b"replacement").expect("replacement");
        }),
    )));
    let result = f
        .boundary
        .create_file(Path::new("parent/temp"), b"data", 0o600);
    assert!(!moved.try_exists().expect("check cleanup"));
    assert_eq!(
        fs::read(dir.join("temp")).expect("replacement"),
        b"replacement"
    );
    f.verify(result);
}

#[test]
fn only_identity_checked_rollback_removes_readonly_tree_contents() {
    let f = Fixture::new();
    let tree = Path::new("parent");
    let id = f.boundary.stat(tree).expect("stat").expect("tree");
    let object = tree
        .join(".git")
        .join("objects")
        .join("pack")
        .join("data.pack");
    let file = f.temp.path().join("root").join(&object);
    fs::create_dir_all(file.parent().expect("parent")).expect("pack directory");
    fs::write(&file, b"pack").expect("object");
    f.boundary.set_read_only(&object, true).expect("read-only");

    let error = f.boundary.remove_tree(tree).expect_err("ordinary removal");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        error.message.contains(&*object.to_string_lossy()),
        "{error:?}"
    );
    assert!(error.message.contains("os error 5"), "{error:?}");
    assert_eq!(
        error.details["os_error"],
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(5))
    );
    assert_eq!(
        error.details["path"],
        JsonValue::String(object.to_string_lossy().into_owned())
    );
    assert!(
        fs::metadata(&file)
            .expect("object")
            .permissions()
            .readonly()
    );

    assert!(f.boundary.remove_tree_expect(tree, &id).expect("rollback"));
    assert!(
        !f.temp
            .path()
            .join("root/parent")
            .try_exists()
            .expect("removed")
    );
    assert_eq!(
        fs::read_dir(f.temp.path().join("root"))
            .expect("root")
            .count(),
        0
    );
}
