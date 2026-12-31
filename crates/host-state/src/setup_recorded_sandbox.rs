use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

fn invalid() -> WeftonError {
    error(
        ErrorCode::InvalidInput,
        "Invalid recorded sandbox input",
        "recorded_sandbox_input_invalid",
    )
}

#[cfg(target_os = "linux")]
fn unsafe_path() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        "Unsafe recorded sandbox path",
        "EUNSAFE",
    )
}

#[cfg(target_os = "linux")]
fn owner() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        "Recorded sandbox owner mismatch",
        "recorded_sandbox_owner_mismatch",
    )
}

#[cfg(target_os = "linux")]
fn unreadable() -> WeftonError {
    error(
        ErrorCode::IoError,
        "Cannot read recorded sandbox",
        "recorded_sandbox_unreadable",
    )
}

#[cfg(target_os = "linux")]
fn malformed() -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        "Invalid recorded sandbox record",
        "recorded_sandbox_malformed",
    )
}

#[cfg(not(target_os = "linux"))]
fn unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "Recorded sandbox boundary unavailable",
        "filesystem_boundary_unavailable",
    )
}

fn valid_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    if text.is_empty() || text.contains('\0') || !path.is_absolute() {
        return false;
    }
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                normalized.push(part)
            }
            _ => return false,
        }
    }
    normalized.as_os_str() == path.as_os_str()
}

#[cfg(target_os = "linux")]
use wefton_foundation::name_bounds::is_js_space;

#[cfg(target_os = "linux")]
fn secret(text: &str) -> bool {
    use wefton_foundation::redact::{held_value_registry, scrub_secrets};
    if scrub_secrets(text, &held_value_registry()) != text {
        return true;
    }
    let c: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let at = |i: usize, s: &str| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    let word = |i: usize| {
        c.get(i)
            .is_some_and(|x| x.is_ascii_alphanumeric() || "_-".contains(*x))
    };
    let blank = |i: usize| c.get(i).is_some_and(|x| is_js_space(*x));
    let skip = |i: usize| (i..=c.len()).find(|k| !blank(*k)).unwrap_or(i);
    let solid = |i: usize| c.get(i).is_some_and(|x| !is_js_space(*x));
    (0..c.len()).any(|i| {
        let gh =
            at(i, "gh") && c.get(i + 2).is_some_and(|x| "pousr".contains(*x)) && at(i + 3, "_");
        (at(i, "sk-") || at(i, "sk_")) && word(i + 3)
            || gh && word(i + 4)
            || at(i, "github_pat_") && word(i + 11)
            || at(i, "bearer") && blank(i + 6) && solid(skip(i + 6))
            || [
                "password", "token", "secret", "apikey", "api_key", "api-key",
            ]
            .iter()
            .any(|key| {
                let k = skip(i + key.len());
                at(i, key) && matches!(c.get(k), Some('=' | ':')) && solid(skip(k + 1))
            })
    })
}

#[cfg(target_os = "linux")]
fn value(input: &mut &str) -> Result<serde_json::Value, WeftonError> {
    *input = input.trim_start_matches([' ', '\n', '\r', '\t']);
    let mut stream = serde_json::Deserializer::from_str(input).into_iter::<serde_json::Value>();
    let item = stream
        .next()
        .ok_or_else(malformed)?
        .map_err(|_| malformed())?;
    *input = &input[stream.byte_offset()..];
    Ok(item)
}

#[cfg(target_os = "linux")]
fn token(input: &mut &str, prefix: char) -> Result<(), WeftonError> {
    *input = input.trim_start_matches([' ', '\n', '\r', '\t']);
    *input = input.strip_prefix(prefix).ok_or_else(malformed)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn parse(bytes: &[u8]) -> Result<(PathBuf, Option<PathBuf>), WeftonError> {
    let mut input = std::str::from_utf8(bytes).map_err(|_| malformed())?;
    let mut data = None;
    let mut sandbox = None;
    token(&mut input, '{')?;
    for index in 0..2 {
        if index != 0 {
            token(&mut input, ',')?;
        }
        let key = value(&mut input)?;
        token(&mut input, ':')?;
        let item = value(&mut input)?;
        match key.as_str() {
            Some("dataDir") if data.is_none() => data = Some(item),
            Some("sandbox") if sandbox.is_none() => sandbox = Some(item),
            _ => return Err(malformed()),
        }
    }
    token(&mut input, '}')?;
    if !input.trim_matches([' ', '\n', '\r', '\t']).is_empty() {
        return Err(malformed());
    }
    let path = |v: serde_json::Value| -> Result<PathBuf, WeftonError> {
        let s = v.as_str().ok_or_else(malformed)?;
        let p = PathBuf::from(s);
        if !valid_path(&p) || secret(s) {
            return Err(malformed());
        }
        Ok(p)
    };
    let data = path(data.ok_or_else(malformed)?)?;
    let sandbox = match sandbox.ok_or_else(malformed)? {
        serde_json::Value::Null => None,
        v => Some(path(v)?),
    };
    Ok((data, sandbox))
}

#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use rustix::fs::{AtFlags, Mode, OFlags, Stat, fstat, open, openat, statat};
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::Read;

    fn same(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev
            && a.st_ino == b.st_ino
            && a.st_mode == b.st_mode
            && a.st_uid == b.st_uid
            && a.st_nlink == b.st_nlink
    }

    fn same_dir(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev
            && a.st_ino == b.st_ino
            && a.st_mode == b.st_mode
            && a.st_uid == b.st_uid
    }

    fn check_ancestor(s: &Stat) -> Result<(), WeftonError> {
        let uid = rustix::process::geteuid().as_raw();
        if !kind(s, libc::S_IFDIR)
            || (s.st_uid != 0 && s.st_uid != uid)
            || (s.st_mode & 0o022 != 0 && s.st_mode & libc::S_ISVTX == 0)
        {
            return Err(unsafe_path());
        }
        Ok(())
    }

    type Fault<'a> = dyn Fn(&str) -> Result<(), rustix::io::Errno> + 'a;

    fn classify(err: rustix::io::Errno, writing: bool) -> WeftonError {
        match err {
            rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
                unsafe_path()
            }
            _ if writing => write_error(),
            _ => unreadable(),
        }
    }

    fn stat(
        parent: &File,
        name: &std::ffi::OsStr,
        writing: bool,
        fault: &Fault<'_>,
    ) -> Result<Stat, WeftonError> {
        fault("stat").map_err(|e| classify(e, writing))?;
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| classify(e, writing))
    }

    fn kind(s: &Stat, mode: u32) -> bool {
        s.st_mode & libc::S_IFMT == mode
    }

    fn check_file(s: &Stat) -> Result<(), WeftonError> {
        check_file_owner(s, rustix::process::geteuid().as_raw())
    }

    fn check_read_file(s: &Stat) -> Result<(), WeftonError> {
        if s.st_mode & 0o7777 == 0 {
            if !kind(s, libc::S_IFREG) || s.st_nlink != 1 {
                return Err(unsafe_path());
            }
            if s.st_uid != rustix::process::geteuid().as_raw() {
                return Err(owner());
            }
            return Ok(());
        }
        check_file(s)
    }

    fn check_file_owner(s: &Stat, uid: u32) -> Result<(), WeftonError> {
        if !kind(s, libc::S_IFREG) || s.st_nlink != 1 {
            return Err(unsafe_path());
        }
        if s.st_uid != uid {
            return Err(owner());
        }
        if s.st_mode & 0o7777 != 0o600 {
            return Err(unsafe_path());
        }
        Ok(())
    }

    fn check_parent(s: &Stat, uid: u32) -> Result<(), WeftonError> {
        if !kind(s, libc::S_IFDIR) {
            return Err(unsafe_path());
        }
        if s.st_uid != uid {
            return Err(owner());
        }
        if s.st_mode & 0o077 != 0 || s.st_mode & 0o700 != 0o700 || s.st_mode & 0o7000 != 0 {
            return Err(unsafe_path());
        }
        Ok(())
    }

    struct Chain {
        dirs: Vec<File>,
        names: Vec<OsString>,
        stats: Vec<Stat>,
    }

    impl Chain {
        fn recheck(&self, writing: bool, fault: &Fault<'_>) -> Result<(), WeftonError> {
            for (i, name) in self.names.iter().enumerate() {
                if !same_dir(&self.stats[i], &stat(&self.dirs[i], name, writing, fault)?)
                    || !same_dir(
                        &self.stats[i],
                        &fstat(&self.dirs[i + 1]).map_err(|e| classify(e, writing))?,
                    )
                {
                    return Err(unsafe_path());
                }
            }
            Ok(())
        }
    }

    fn acquire(path: &Path, fault: &Fault<'_>) -> Result<Option<Chain>, WeftonError> {
        let root = File::from(
            open(
                "/",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| unreadable())?,
        );
        let mut chain = Chain {
            dirs: vec![root],
            names: Vec::new(),
            stats: Vec::new(),
        };
        let parts: Vec<_> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n),
                _ => None,
            })
            .collect();
        for (index, part) in parts.iter().copied().enumerate() {
            let parent = chain.dirs.last().ok_or_else(unreadable)?;
            check_ancestor(&fstat(parent).map_err(|_| unreadable())?)?;
            let before = match statat(parent, part, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) => s,
                Err(rustix::io::Errno::NOENT) => {
                    chain.recheck(false, fault)?;
                    return Ok(None);
                }
                Err(e) => return Err(classify(e, false)),
            };
            if index + 1 == parts.len() {
                check_parent(&before, rustix::process::geteuid().as_raw())?;
            } else if !kind(&before, libc::S_IFDIR) {
                return Err(unsafe_path());
            }
            let fd = openat(
                parent,
                part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| match e {
                rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
                    unsafe_path()
                }
                _ => unreadable(),
            })?;
            let file = File::from(fd);
            if !same_dir(&before, &fstat(&file).map_err(|_| unreadable())?)
                || !same_dir(&before, &stat(parent, part, false, fault)?)
            {
                return Err(unsafe_path());
            }
            chain.names.push(part.to_os_string());
            chain.stats.push(before);
            chain.dirs.push(file);
        }
        check_parent(
            &fstat(chain.dirs.last().ok_or_else(unreadable)?).map_err(|_| unreadable())?,
            rustix::process::geteuid().as_raw(),
        )?;
        chain.recheck(false, fault)?;
        Ok(Some(chain))
    }

    fn write_error() -> WeftonError {
        error(
            ErrorCode::IoError,
            "Cannot write recorded sandbox",
            "recorded_sandbox_write_failed",
        )
    }

    fn commit_error() -> WeftonError {
        error(
            ErrorCode::IoError,
            "Recorded sandbox commit unconfirmed",
            "recorded_sandbox_commit_unconfirmed",
        )
    }

    fn write_chain(
        path: &Path,
        sync: &dyn Fn(&File, bool) -> std::io::Result<()>,
        fault: &Fault<'_>,
    ) -> Result<Chain, WeftonError> {
        let root = File::from(
            open(
                "/",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| write_error())?,
        );
        let mut chain = Chain {
            dirs: vec![root],
            names: Vec::new(),
            stats: Vec::new(),
        };
        let parts: Vec<_> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n),
                _ => None,
            })
            .collect();
        for (index, part) in parts.iter().copied().enumerate() {
            chain.recheck(true, fault)?;
            let parent = chain.dirs.last().ok_or_else(write_error)?;
            check_ancestor(&fstat(parent).map_err(|_| write_error())?)?;
            let before = match statat(parent, part, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) => s,
                Err(rustix::io::Errno::NOENT) => {
                    rustix::fs::mkdirat(parent, part, Mode::from_bits_truncate(0o700))
                        .map_err(|_| write_error())?;
                    let s = statat(parent, part, AtFlags::SYMLINK_NOFOLLOW)
                        .map_err(|e| classify(e, true))?;
                    sync(parent, true).map_err(|_| write_error())?;
                    s
                }
                Err(e) => return Err(classify(e, true)),
            };
            if index + 1 == parts.len() {
                check_parent(&before, rustix::process::geteuid().as_raw())?;
            } else if !kind(&before, libc::S_IFDIR) {
                return Err(unsafe_path());
            }
            let fd = openat(
                parent,
                part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| match e {
                rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
                    unsafe_path()
                }
                _ => write_error(),
            })?;
            let file = File::from(fd);
            if !same_dir(&before, &fstat(&file).map_err(|_| write_error())?)
                || !same_dir(&before, &stat(parent, part, true, fault)?)
            {
                return Err(unsafe_path());
            }
            sync(&file, true).map_err(|_| write_error())?;
            chain.names.push(part.to_os_string());
            chain.stats.push(before);
            chain.dirs.push(file);
        }
        check_parent(
            &fstat(chain.dirs.last().ok_or_else(write_error)?).map_err(|_| write_error())?,
            rustix::process::geteuid().as_raw(),
        )?;
        chain.recheck(true, fault)?;
        Ok(chain)
    }

    struct Temp<'a> {
        dir: &'a File,
        name: OsString,
        identity: Stat,
        live: bool,
    }
    impl Drop for Temp<'_> {
        fn drop(&mut self) {
            if self.live
                && let Ok(current) =
                    statat(self.dir, self.name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
                && same(&self.identity, &current)
            {
                let _ = rustix::fs::unlinkat(self.dir, self.name.as_os_str(), AtFlags::empty());
            }
        }
    }

    pub(super) fn write(record_file: &Path, bytes: &[u8]) -> Result<(), WeftonError> {
        write_with_sync(record_file, bytes, |file, _| file.sync_all(), &|_| Ok(()))
    }

    fn write_with_sync(
        record_file: &Path,
        bytes: &[u8],
        sync: impl Fn(&File, bool) -> std::io::Result<()>,
        fault: &Fault<'_>,
    ) -> Result<(), WeftonError> {
        let chain = write_chain(record_file.parent().ok_or_else(invalid)?, &sync, fault)?;
        replace_at(
            chain.dirs.last().ok_or_else(write_error)?,
            record_file.file_name().ok_or_else(invalid)?,
            bytes,
            &sync,
            &|| chain.recheck(true, fault),
            check_file,
            fault,
        )
    }

    fn replace_at(
        dir: &File,
        name: &std::ffi::OsStr,
        bytes: &[u8],
        sync: &dyn Fn(&File, bool) -> std::io::Result<()>,
        recheck: &dyn Fn() -> Result<(), WeftonError>,
        check_existing: fn(&Stat) -> Result<(), WeftonError>,
        fault: &Fault<'_>,
    ) -> Result<(), WeftonError> {
        use std::io::Write;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| write_error())?;
        let temp_name: OsString =
            format!(".wefton-{:032x}.tmp", u128::from_ne_bytes(random)).into();
        let fd = openat(
            dir,
            temp_name.as_os_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(|_| write_error())?;
        let mut file = File::from(fd);
        let identity = fstat(&file).map_err(|_| write_error())?;
        let mut temp = Temp {
            dir,
            name: temp_name,
            identity,
            live: true,
        };
        check_file(&identity)?;
        file.write_all(bytes).map_err(|_| write_error())?;
        sync(&file, false).map_err(|_| write_error())?;
        sync(dir, true).map_err(|_| write_error())?;
        recheck()?;
        match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => check_existing(&s)?,
            Err(rustix::io::Errno::NOENT) => (),
            Err(e) => return Err(classify(e, true)),
        }
        if !same(&identity, &stat(dir, temp.name.as_os_str(), true, fault)?) {
            return Err(unsafe_path());
        }
        rustix::fs::renameat(dir, temp.name.as_os_str(), dir, name).map_err(|_| write_error())?;
        temp.live = false;
        sync(dir, true).map_err(|_| commit_error())?;
        Ok(())
    }

    pub(super) fn read(data: &Path, record: &Path) -> Result<Option<PathBuf>, WeftonError> {
        read_with_fault(data, record, &|_| Ok(()))
    }

    fn read_with_fault(
        data: &Path,
        record: &Path,
        fault: &Fault<'_>,
    ) -> Result<Option<PathBuf>, WeftonError> {
        let parent = record.parent().ok_or_else(invalid)?;
        let name = record.file_name().ok_or_else(invalid)?;
        let Some(chain) = acquire(parent, fault)? else {
            return Ok(None);
        };
        let dir = chain.dirs.last().ok_or_else(unreadable)?;
        let before = match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => s,
            Err(rustix::io::Errno::NOENT) => {
                chain.recheck(false, fault)?;
                return Ok(None);
            }
            Err(e) => return Err(classify(e, false)),
        };
        check_read_file(&before)?;
        fault("before_open").map_err(|e| classify(e, false))?;
        let fd = match openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(err) => {
                if matches!(
                    err,
                    rustix::io::Errno::LOOP
                        | rustix::io::Errno::NOTDIR
                        | rustix::io::Errno::ISDIR
                        | rustix::io::Errno::NOENT
                ) {
                    return Err(unsafe_path());
                }
                let current = match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(current) => current,
                    Err(e) => return Err(classify(e, false)),
                };
                if !same(&before, &current) {
                    return Err(unsafe_path());
                }
                check_read_file(&current)?;
                return Err(unreadable());
            }
        };
        let mut file = File::from(fd);
        let opened = fstat(&file).map_err(|_| unreadable())?;
        if !same(&before, &opened) {
            return Err(unsafe_path());
        }
        check_file(&opened)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|_| unreadable())?;
        if !same(&opened, &fstat(&file).map_err(|_| unreadable())?)
            || !same(&opened, &stat(dir, name, false, fault)?)
        {
            return Err(unsafe_path());
        }
        chain.recheck(false, fault)?;
        let (stored, sandbox) = parse(&bytes)?;
        if stored != data {
            return Err(error(
                ErrorCode::Forbidden,
                "Recorded sandbox data directory mismatch",
                "recorded_sandbox_data_dir_mismatch",
            ));
        }
        Ok(sandbox)
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn fixture() -> std::io::Result<Cleanup> {
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| std::io::Error::other("random unavailable"))?;
            let path =
                std::env::temp_dir().join(format!("c5-fault-{:032x}", u128::from_ne_bytes(random)));
            std::fs::create_dir(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
            Ok(Cleanup(path))
        }

        #[test]
        fn stat_eio_and_file_replacement_refuse() -> std::io::Result<()> {
            let fixture = fixture()?;
            let file = fixture.0.join("config.json");
            let other = fixture.0.join("other");
            std::fs::write(&file, b"old")?;
            std::fs::write(&other, b"new")?;
            for path in [&file, &other] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            }
            let fault = |event: &str| {
                if event == "stat" {
                    Err(rustix::io::Errno::IO)
                } else {
                    Ok(())
                }
            };
            assert_eq!(
                read_with_fault(&fixture.0, &file, &fault),
                Err(unreadable())
            );
            assert_eq!(
                write_with_sync(&file, b"replacement", |f, _| f.sync_all(), &fault),
                Err(write_error())
            );
            assert_eq!(std::fs::read(&file)?, b"old");
            let swap = |event: &str| {
                if event == "before_open" {
                    let temp = fixture.0.join("swap");
                    std::fs::rename(&file, &temp).map_err(|_| rustix::io::Errno::IO)?;
                    std::fs::rename(&other, &file).map_err(|_| rustix::io::Errno::IO)?;
                    std::fs::rename(temp, &other).map_err(|_| rustix::io::Errno::IO)?;
                }
                Ok(())
            };
            assert_eq!(
                read_with_fault(&fixture.0, &file, &swap),
                Err(unsafe_path())
            );
            assert_eq!(std::fs::read(&file)?, b"new");
            assert_eq!(std::fs::read(&other)?, b"old");
            let mut names = std::fs::read_dir(&fixture.0)?
                .map(|entry| entry.map(|e| e.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            names.sort();
            assert_eq!(
                names,
                vec![OsString::from("config.json"), OsString::from("other")]
            );
            Ok(())
        }

        #[test]
        fn directory_and_commit_sync_failures() -> std::io::Result<()> {
            use std::cell::Cell;
            let fixture = fixture()?;
            let count = Cell::new(0);
            let baseline = fixture.0.join("base");
            std::fs::create_dir(&baseline)?;
            std::fs::set_permissions(&baseline, std::fs::Permissions::from_mode(0o700))?;
            let dest = baseline.join("one/two/config.json");
            assert_eq!(
                write_with_sync(
                    &dest,
                    b"new",
                    |f, _| {
                        count.set(count.get() + 1);
                        f.sync_all()
                    },
                    &|_| Ok(()),
                ),
                Ok(())
            );
            let calls = count.get();
            for fail in 0..calls {
                let root = fixture.0.join(format!("case-{fail}"));
                std::fs::create_dir(&root)?;
                std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
                let dest = root.join("one/two/config.json");
                let index = Cell::new(0);
                let result = write_with_sync(
                    &dest,
                    b"new",
                    |f, _| {
                        let current = index.get();
                        index.set(current + 1);
                        if current == fail {
                            Err(std::io::Error::other("injected sync failure"))
                        } else {
                            f.sync_all()
                        }
                    },
                    &|_| Ok(()),
                );
                if fail + 1 == calls {
                    assert_eq!(result, Err(commit_error()));
                    assert_eq!(std::fs::read(&dest)?, b"new");
                } else {
                    assert_eq!(result, Err(write_error()));
                    assert!(!dest.exists());
                }
            }
            Ok(())
        }

        #[test]
        fn owner_and_sync_failure_refusals() -> std::io::Result<()> {
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| std::io::Error::other("random unavailable"))?;
            let path =
                std::env::temp_dir().join(format!("c5-sync-{:032x}", u128::from_ne_bytes(random)));
            std::fs::create_dir(&path)?;
            let _cleanup = Cleanup(path.clone());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
            let dest = path.join("config.json");
            std::fs::write(&dest, b"old")?;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600))?;

            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(&path)?.uid();
            assert_eq!(uid, rustix::process::geteuid().as_raw());
            let parent_stat = fstat(File::open(&path)?).map_err(std::io::Error::from)?;
            assert_eq!(
                check_parent(&parent_stat, uid.wrapping_add(1)),
                Err(owner())
            );
            let stat = fstat(File::open(&dest)?).map_err(std::io::Error::from)?;
            assert_eq!(
                check_file_owner(&stat, stat.st_uid.wrapping_add(1)),
                Err(owner())
            );
            for fail_parent in [false, true] {
                let result = write_with_sync(
                    &dest,
                    b"new",
                    |file, parent| {
                        if parent == fail_parent {
                            Err(std::io::Error::other("injected sync failure"))
                        } else {
                            file.sync_all()
                        }
                    },
                    &|_| Ok(()),
                );
                assert_eq!(result, Err(write_error()));
                assert_eq!(std::fs::read(&dest)?, b"old");
                let entries = std::fs::read_dir(&path)?
                    .map(|entry| entry.map(|e| e.file_name()))
                    .collect::<std::io::Result<Vec<_>>>()?;
                assert_eq!(entries, vec![OsString::from("config.json")]);
            }
            Ok(())
        }
    }
}

pub(super) fn read(data: &Path, record: &Path) -> Result<Option<PathBuf>, WeftonError> {
    if !valid_path(data) || !valid_path(record) || record.file_name().is_none() {
        return Err(invalid());
    }
    #[cfg(target_os = "linux")]
    {
        native::read(data, record)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unavailable())
    }
}

pub(super) fn write(
    record_file: &Path,
    record: &crate::core_locations::PointerRecord,
) -> Result<(), WeftonError> {
    if !valid_path(record_file)
        || record_file.file_name().is_none()
        || !valid_path(&record.data_dir)
        || record.sandbox.as_ref().is_some_and(|p| !valid_path(p))
    {
        return Err(invalid());
    }
    #[cfg(target_os = "linux")]
    {
        let data = record.data_dir.to_str().ok_or_else(invalid)?;
        let sandbox = record
            .sandbox
            .as_ref()
            .map(|p| p.to_str().ok_or_else(invalid))
            .transpose()?;
        if secret(data) || sandbox.is_some_and(secret) {
            return Err(invalid());
        }
        let data_json = serde_json::to_string(data).map_err(|_| invalid())?;
        let sandbox_json = serde_json::to_string(&sandbox).map_err(|_| invalid())?;
        let bytes = format!("{{\n  \"dataDir\": {data_json},\n  \"sandbox\": {sandbox_json}\n}}\n");
        native::write(record_file, bytes.as_bytes())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(unavailable())
    }
}
