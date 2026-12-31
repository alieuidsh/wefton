//! Validate the entire input before publishing anything. Walk from held
//! directory descriptors and never follow a link, including at the destination.
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::{
    fs::File,
    io::{self, Read},
    os::fd::AsRawFd,
    path::Path,
};
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::red_list_rules::{CompiledRedList, RedListMatch};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const LIMIT: u64 = 16 * 1024 * 1024;
type ImportResult<T> = Result<T, WeftonError>;

pub(super) fn denied(path: &Path, en: &str, zh: &str) -> WeftonError {
    // Debug formatting escapes control characters in untrusted filenames.
    super::failure(
        "community_import_refused",
        &format!("Cannot import {path:?}. {en}"),
        &format!("無法匯入 {path:?}，{zh}"),
    )
}

trait AtPath<T> {
    fn at(self, path: &Path) -> ImportResult<T>;
}
impl<T, E: Into<io::Error>> AtPath<T> for Result<T, E> {
    fn at(self, path: &Path) -> ImportResult<T> {
        self.map_err(|error| {
            let error = error.into();
            denied(
                path,
                &error.to_string(),
                &format!("檔案操作失敗（{error}）"),
            )
        })
    }
}

fn directory(path: &Path) -> ImportResult<File> {
    let mut fd = fs::open("/", DIR, Mode::empty()).at(path)?;
    let mut cursor = std::path::PathBuf::from("/");
    for part in path.components() {
        let name = match part {
            std::path::Component::RootDir => continue,
            std::path::Component::Normal(name) => name,
            _ => return Err(denied(path, "Use a path without ..", "路徑不可含 ..")),
        };
        cursor.push(name);
        fd = match fs::openat(&fd, name, DIR, Mode::empty()) {
            Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => {
                let meta = fs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW).at(&cursor)?;
                if FileType::from_raw_mode(meta.st_mode) == FileType::Symlink {
                    return Err(link(&cursor));
                }
                return Err(denied(&cursor, "Expected a directory", "必須是目錄"));
            }
            result => result.at(&cursor)?,
        };
    }
    Ok(fd.into())
}

pub(super) fn copy(root: &Path, home: &Path, id: &str, source: &Path) -> ImportResult<()> {
    let home = home.canonicalize().at(home)?;
    let source = std::path::absolute(source).at(source)?;
    let overlaps = |path: &Path| source.starts_with(path) || path.starts_with(&source);
    if overlaps(root)
        || super::community_login::reserved(&home)
            .map_err(|e| {
                denied(
                    Path::new(&e.field),
                    "Cannot verify reserved path",
                    "無法驗證保留路徑",
                )
            })?
            .iter()
            .any(|p| overlaps(p))
        || [".local/bin", ".config/autostart", ".config/systemd/user"]
            .iter()
            .any(|rel| overlaps(&home.join(rel)))
    {
        return Err(denied(
            &source,
            "Overlaps a reserved path",
            "與保留路徑重疊",
        ));
    }
    let input = directory(&source)?;
    let mut homes = wefton_isolation_backends::host_inventory::HostInventoryOwner::system()
        .snapshot()
        .map_err(|_| {
            denied(
                &source,
                "Cannot check user home directories",
                "無法檢查使用者家目錄",
            )
        })?
        .user_homes;
    homes.push(home.to_str().ok_or_else(|| invalid_name(&home))?.to_owned());
    let rules = CompiledRedList::compile(&homes, Some(root), None).map_err(|_| {
        denied(
            &root.join("red-list.txt"),
            "Cannot load red-list rules",
            "無法載入紅名單規則",
        )
    })?;
    let mut budget = Budget {
        rules: &rules,
        left: 256,
        bytes: LIMIT,
    };
    let stage = tempfile::Builder::new()
        .prefix(".login-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(root)
        .at(root)?;
    budget.walk(&input, &source, stage.path(), 0)?;
    if budget.left == 256 {
        return Err(denied(&source, "Directory is empty", "目錄是空的"));
    }
    let store = wefton_host_state::community_store::ensure(root, id).map_err(|_| {
        denied(
            &root.join("logins/community").join(id),
            "Cannot open a private store",
            "無法開啟專用登入目錄",
        )
    })?;
    publish(stage.path(), &store)
}

fn publish(stage: &Path, store: &Path) -> ImportResult<()> {
    let to = directory(store)?;
    let from = directory(stage)?;
    let names = std::fs::read_dir(stage)
        .at(stage)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<Vec<_>>>()
        .at(stage)?;
    // Never open a file placed by the runtime for writing. Renaming a
    // staged file replaces the directory entry without following links.
    for name in &names {
        let target = store.join(name);
        let meta = match fs::statat(&to, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => continue,
            result => result.at(&target)?,
        };
        match FileType::from_raw_mode(meta.st_mode) {
            FileType::RegularFile if stage.join(name).is_file() => {}
            FileType::Directory => {
                return Err(denied(
                    &target,
                    "Store directory already exists",
                    "登入目錄中已有同名子目錄",
                ));
            }
            FileType::Symlink => return Err(link(&target)),
            _ => {
                return Err(denied(
                    &target,
                    "Conflicting store entry",
                    "登入目錄中已有不同類型的同名項目",
                ));
            }
        }
    }
    for name in names {
        fs::renameat(&from, &name, &to, &name).at(&store.join(name))?;
    }
    Ok(())
}

fn invalid_name(path: &Path) -> WeftonError {
    denied(
        path,
        "Expected UTF-8 without control characters",
        "必須使用不含控制字元的 UTF-8 路徑",
    )
}
fn link(path: &Path) -> WeftonError {
    denied(path, "Symbolic links are not allowed", "不可含符號連結")
}
fn too_large(path: &Path) -> WeftonError {
    denied(path, "Import exceeds 16 MiB", "匯入總量超過 16 MiB")
}

struct Budget<'a> {
    rules: &'a CompiledRedList,
    left: usize,
    bytes: u64,
}
impl Budget<'_> {
    fn allowed(&self, path: &Path) -> ImportResult<()> {
        if path.to_str().is_none_or(|s| s.contains(char::is_control)) {
            return Err(invalid_name(path));
        }
        if !matches!(
            self.rules.classify_with_ancestors(path, None),
            Ok(RedListMatch::Allowed)
        ) {
            return Err(denied(
                path,
                "Blocked by red-list rules",
                "紅名單規則禁止此路徑",
            ));
        }
        Ok(())
    }
    fn walk(&mut self, dir: &File, path: &Path, out: &Path, depth: usize) -> ImportResult<()> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        self.allowed(path)?;
        if depth > 16 {
            return Err(denied(
                path,
                "More than 16 directory levels",
                "目錄深度超過 16 層",
            ));
        }
        for entry in std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd())).at(path)? {
            let name = entry.at(path)?.file_name();
            let child = path.join(&name);
            self.left = self
                .left
                .checked_sub(1)
                .ok_or_else(|| denied(&child, "More than 256 entries", "匯入項目超過 256 項"))?;
            self.allowed(&child)?;
            let target = out.join(&name);
            let meta = fs::statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW).at(&child)?;
            match FileType::from_raw_mode(meta.st_mode) {
                FileType::Directory => {
                    let next = fs::openat(dir, &name, DIR, Mode::empty()).at(&child)?;
                    std::fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&target)
                        .at(&target)?;
                    self.walk(&next.into(), &child, &target, depth + 1)?;
                }
                FileType::RegularFile => {
                    if meta.st_nlink != 1 {
                        return Err(denied(&child, "Hard links are not allowed", "不可含硬連結"));
                    }
                    if meta.st_size as u64 > self.bytes {
                        return Err(too_large(&child));
                    }
                    let fd = fs::openat(
                        dir,
                        &name,
                        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                        Mode::empty(),
                    )
                    .at(&child)?;
                    let now = fs::fstat(&fd).at(&child)?;
                    if meta.st_dev != now.st_dev
                        || meta.st_ino != now.st_ino
                        || now.st_nlink != 1
                        || FileType::from_raw_mode(now.st_mode) != FileType::RegularFile
                    {
                        return Err(denied(
                            &child,
                            "File changed during import",
                            "檔案在匯入時變動",
                        ));
                    }
                    let mut dest = std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(&target)
                        .at(&target)?;
                    let n =
                        io::copy(&mut File::from(fd).take(self.bytes + 1), &mut dest).at(&child)?;
                    self.bytes = self.bytes.checked_sub(n).ok_or_else(|| too_large(&child))?;
                }
                FileType::Symlink => return Err(link(&child)),
                _ => {
                    return Err(denied(
                        &child,
                        "Special files are not allowed",
                        "不可含特殊檔案",
                    ));
                }
            }
        }
        Ok(())
    }
}
