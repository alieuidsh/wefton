use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const SPAWN_RETRY_ATTEMPTS: u32 = 100;
pub const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(10);

pub fn is_text_file_busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ExecutableFileBusy
}

pub fn with_etxtbsy_retry<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut attempts = 0;
    loop {
        match operation() {
            Err(error) if is_text_file_busy(&error) && attempts < SPAWN_RETRY_ATTEMPTS => {
                attempts += 1;
                std::thread::sleep(SPAWN_RETRY_DELAY);
            }
            outcome => return outcome,
        }
    }
}

pub fn spawn_retry(command: &mut Command) -> io::Result<Child> {
    crate::test_lang::pin_child_lang(command);
    let child =
        with_etxtbsy_retry(|| wefton_foundation::spawn_gate::exclusive(|| command.spawn()))?;
    // Every child started through this helper is this process's own: note it
    // so the orphan reaper never takes it. No forget: a stale note shields
    // nothing (a reaped pid is no zombie, a reused number has another start
    // time), and the map lives only as long as the test process.
    crate::testproc::note_spawned(child.id());
    Ok(child)
}

pub fn output_retry(command: &mut Command) -> io::Result<Output> {
    // Match the former output helper: close stdin and capture stdout and stderr, overriding configured stdio.
    crate::test_lang::pin_child_lang(command);
    with_etxtbsy_retry(|| {
        wefton_foundation::spawn_gate::exclusive(|| {
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .output()
        })
    })
}

pub fn status_retry(command: &mut Command) -> io::Result<ExitStatus> {
    crate::test_lang::pin_child_lang(command);
    with_etxtbsy_retry(|| wefton_foundation::spawn_gate::exclusive(|| command.status()))
}

static WRITE_SERIAL: AtomicU64 = AtomicU64::new(0);

fn temp_sibling(path: &Path) -> io::Result<PathBuf> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::env::current_dir()?,
    };
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "fixture path has no file name")
    })?;
    let unique = format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        WRITE_SERIAL.fetch_add(1, Ordering::SeqCst)
    );
    Ok(parent.join(unique))
}

#[cfg(unix)]
fn chmod_temp(temp: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(temp, std::fs::Permissions::from_mode(mode))
}

#[cfg(unix)]
fn write_published(temp: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\"")
        .arg("wefton-fixture-writer")
        .arg(temp)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let _noted = crate::testproc::NotedSpawn::note(&child);
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("fixture writer stdin is unavailable"))?;
        stdin.write_all(contents)?;
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "fixture writer exited with {status}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_published(temp: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(temp)?;
    file.write_all(contents)?;
    Ok(())
}

pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let temp = temp_sibling(path)?;
    let result = (|| {
        write_published(&temp, contents)?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub fn write_executable(path: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    let temp = temp_sibling(path)?;
    let result = (|| {
        write_published(&temp, contents)?;
        #[cfg(unix)]
        chmod_temp(&temp, mode)?;
        #[cfg(not(unix))]
        let _ = mode;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub fn copy_executable(source: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(source)?.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let mode = 0o755;
    let bytes = std::fs::read(source)?;
    write_executable(dest, &bytes, mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_recovers_from_transient_busy() {
        let mut calls = 0;
        let result = with_etxtbsy_retry(|| {
            calls += 1;
            if calls < 3 {
                Err(io::Error::from(io::ErrorKind::ExecutableFileBusy))
            } else {
                Ok("ready")
            }
        });
        assert_eq!(result.unwrap(), "ready");
        assert_eq!(calls, 3);
    }

    #[test]
    fn retry_returns_the_last_busy_error_after_its_budget() {
        let mut calls: u32 = 0;
        let result: io::Result<()> = with_etxtbsy_retry(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::ExecutableFileBusy))
        });
        let error = result.expect_err("the budget must eventually give up");
        assert!(is_text_file_busy(&error), "the busy error passes through");
        assert_eq!(calls, SPAWN_RETRY_ATTEMPTS + 1);
    }

    #[test]
    fn retry_passes_other_errors_through_immediately() {
        let mut calls = 0;
        let result: io::Result<()> = with_etxtbsy_retry(|| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::NotFound, "no such binary"))
        });
        assert_eq!(
            result.expect_err("other errors are not retried").kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(calls, 1);
    }

    #[test]
    #[cfg(unix)]
    fn written_fixture_spawns_and_leaves_no_temp_files() {
        let dir = fresh_dir();
        let fixture = dir.join("busy-probe-fixture");
        write_executable(&fixture, b"#!/bin/sh\necho fixture-ok\n", 0o755).unwrap();
        let output = std::process::Command::new(&fixture)
            .output()
            .expect("the finished fixture spawns");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"fixture-ok\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&fixture).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        let leftovers: Vec<_> = std::fs::read_dir(&*dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "tmp")
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
            })
            .collect();
        assert!(leftovers.is_empty(), "temp files remain: {leftovers:?}");
    }

    #[test]
    #[cfg(unix)]
    fn copied_fixture_keeps_its_bytes_and_mode() {
        let dir = fresh_dir();
        let source = dir.join("copy-source");
        let dest = dir.join("copy-dest");
        write_executable(&source, b"#!/bin/sh\necho copied-ok\n", 0o700).unwrap();
        copy_executable(&source, &dest).unwrap();
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            b"#!/bin/sh\necho copied-ok\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let output = std::process::Command::new(&dest)
            .output()
            .expect("the copied fixture spawns");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"copied-ok\n");
    }

    #[test]
    #[cfg(not(unix))]
    fn published_fixtures_leave_no_temp_files() {
        let dir = fresh_dir();
        let fixture = dir.join("portable-fixture");
        let contents = b"fixture-bytes";
        write_executable(&fixture, contents, 0o755).unwrap();
        assert_eq!(std::fs::read(&fixture).unwrap(), contents);
        let copied = dir.join("portable-copy");
        copy_executable(&fixture, &copied).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), contents);
        let atomic = dir.join("portable-atomic");
        write_atomic(&atomic, contents).unwrap();
        assert_eq!(std::fs::read(&atomic).unwrap(), contents);
        let leftovers: Vec<_> = std::fs::read_dir(&*dir)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "tmp")
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
            })
            .collect();
        assert!(leftovers.is_empty(), "temp files remain: {leftovers:?}");
    }

    fn fresh_dir() -> crate::TempDir {
        crate::TempDir::new("wefton-exec-fixture-test")
    }
}
