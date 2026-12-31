use super::*;

/// Hide a valid legacy marker without deleting it or following Git metadata links.
pub(super) fn ensure(
    work: &File,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    match read_generation(work) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let git = match openat(work, ".git", DIR, Mode::empty()) {
        Ok(git) => File::from(git),
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if git.metadata()?.uid() != rustix::process::geteuid().as_raw() {
        return Err(refused());
    }
    match mkdirat(&git, "info", Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let info = File::from(openat(&git, "info", DIR, Mode::empty())?);
    if info.metadata()?.uid() != rustix::process::geteuid().as_raw() {
        return Err(refused());
    }
    let mut file = File::from(openat(
        &info,
        "exclude",
        OFlags::RDWR
            | OFlags::APPEND
            | OFlags::CREATE
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC
            | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.len() > 1024 * 1024
    {
        return Err(refused());
    }
    lock_exclusive_until(
        &file,
        deadline.min(Instant::now() + PREPARE_LOCK_BUDGET),
        cancelled,
    )?;
    let mut existing = String::new();
    file.try_clone()?
        .take(1024 * 1024 + 1)
        .read_to_string(&mut existing)?;
    if existing.len() > 1024 * 1024 {
        return Err(refused());
    }
    if existing.lines().rev().find(|line| !line.trim().is_empty())
        != Some("/.wefton-target-generation")
    {
        file.write_all(b"\n/.wefton-target-generation\n")?;
    }
    Ok(())
}
