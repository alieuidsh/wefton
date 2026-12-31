//! Home-dir and file-identity reads for the sign-in binding: a
//! stored probe row belongs to the login file whose bytes answered.
//! Environment and filesystem reads live here because the contract
//! and domain layers they serve must stay pure. Every home override
//! (GROK_HOME, COPILOT_HOME and the rest) is read by ONE function,
//! [`login_dir_for_runtime`], over the ONE table below, so the probe
//! path and the login-presence check can never disagree about what a
//! variable names.

use std::path::{Path, PathBuf};

/// Whether a runtime's home override names the runtime's own folder
/// (the sign-in file joins directly) or its parent (the runtime's
/// folder joins below it first). GROK_HOME, COPILOT_HOME, CODEX_HOME
/// and CURSOR_CONFIG_DIR name the runtime's folder: the launch
/// environment sets each to what would be `~/.grok` and friends (see
/// `account_login_env` and the ACP manifests, which set
/// `GROK_HOME={state_dir}/.grok`). XDG_CONFIG_HOME names a parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeOverrideKind {
    RuntimeDir,
    ParentDir,
}

/// Where a runtime keeps its host sign-in: the override variable
/// with its kind, the folder below the override, the folder below
/// HOME when the override is unset, and the file below that folder.
/// Runtimes without a file login (agy, pi's env key) have no row.
pub struct LoginLocation {
    pub var: Option<(&'static str, HomeOverrideKind)>,
    pub below_var: &'static str,
    pub below_home: &'static str,
    pub file: &'static str,
}

/// The one sign-in location table, by full runtime id.
pub fn login_location(runtime: &str) -> Option<LoginLocation> {
    match runtime {
        "openai.codex" => Some(LoginLocation {
            var: Some(("CODEX_HOME", HomeOverrideKind::RuntimeDir)),
            below_var: "",
            below_home: ".codex",
            file: "auth.json",
        }),
        "github.copilot" => Some(LoginLocation {
            var: Some(("COPILOT_HOME", HomeOverrideKind::RuntimeDir)),
            below_var: "",
            below_home: ".copilot",
            file: "config.json",
        }),
        "xai.grok" => Some(LoginLocation {
            var: Some(("GROK_HOME", HomeOverrideKind::RuntimeDir)),
            below_var: "",
            below_home: ".grok",
            file: "auth.json",
        }),
        "meta.muse" => Some(LoginLocation {
            var: Some(("XDG_CONFIG_HOME", HomeOverrideKind::ParentDir)),
            below_var: "muse",
            below_home: ".config/muse",
            file: "auth.json",
        }),
        "cursor.cursor" => Some(LoginLocation {
            var: Some(("CURSOR_CONFIG_DIR", HomeOverrideKind::RuntimeDir)),
            below_var: "",
            below_home: ".config/cursor",
            file: "auth.json",
        }),
        _ => None,
    }
}

/// The ONE reader of every home override: the runtime's sign-in
/// folder below the override when it names one, else below HOME. No
/// existence filter: callers that need presence check the file.
pub fn login_dir_for_runtime(runtime: &str) -> Option<PathBuf> {
    login_dir_for_runtime_with(runtime, &|key| std::env::var_os(key))
}

fn login_dir_for_runtime_with(
    runtime: &str,
    get: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let location = login_location(runtime)?;
    if let Some((var, _)) = location.var
        && let Some(value) = get(var)
    {
        let dir = PathBuf::from(value);
        return Some(if location.below_var.is_empty() {
            dir
        } else {
            dir.join(location.below_var)
        });
    }
    get("HOME").map(|home| PathBuf::from(home).join(location.below_home))
}

/// The runtime's sign-in folder below an explicit home dir (tests and
/// callers that already resolved one): same table, no environment.
pub fn login_dir_below_home(runtime: &str, home: &Path) -> Option<PathBuf> {
    login_location(runtime).map(|location| home.join(location.below_home))
}

/// The runtime's host sign-in file below an explicit home dir.
/// Presence only; contents are never read.
pub fn login_file_below_home(runtime: &str, home: &Path) -> Option<PathBuf> {
    let location = login_location(runtime)?;
    let file = home.join(location.below_home).join(location.file);
    file.is_file().then_some(file)
}

/// The runtime's host sign-in file through the one override reader.
/// Presence only; contents are never read.
pub fn login_file_for_runtime(runtime: &str) -> Option<PathBuf> {
    let location = login_location(runtime)?;
    let file = login_dir_for_runtime(runtime)?.join(location.file);
    file.is_file().then_some(file)
}

/// sha256 hex of a file's bytes, for the sign-in binding. Files
/// above 1 MiB and any read failure answer None (unknown): a
/// sign-in file is bytes, not megabytes.
pub fn file_id(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    Some(crate::sha256_hex(&bytes))
}

/// A throw-away home directory for one host-side vendor-program start:
/// empty, private, removed when dropped. The ports layer they serve
/// must stay pure, so the directory mechanics live here.
pub struct ThrowawayHome {
    path: PathBuf,
    parent: PathBuf,
    remove_parent: bool,
}

impl ThrowawayHome {
    /// The directory itself.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ThrowawayHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
        // A dry run must write nothing: when this home made the
        // parent, an empty parent goes away with it (`remove_dir`
        // refuses a non-empty one, so parallel homes are safe).
        if self.remove_parent {
            let _ = std::fs::remove_dir(&self.parent);
        }
    }
}

/// Creates an empty private (`0700`) throw-away home below
/// `<data_dir>/tmp`, named `<prefix>-<nanos>-<slot>`. No process id is
/// used in this crate; the clock stamp, a counter and the create retry
/// keep names unique. At most 64 slots are tried.
pub fn make_throwaway_home(data_dir: &Path, prefix: &str) -> std::io::Result<ThrowawayHome> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = data_dir.join("tmp");
    let remove_parent = std::fs::symlink_metadata(&parent).is_err();
    std::fs::create_dir_all(&parent)?;
    for _ in 0..64 {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let slot = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{prefix}-{stamp}-{slot}"));
        match std::fs::create_dir(&path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
                }
                return Ok(ThrowawayHome {
                    path,
                    parent,
                    remove_parent,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free throw-away home slot under the data dir",
    ))
}

#[cfg(target_os = "linux")]
fn pinned_home_dir(data: &Path, dir: &Path) -> std::io::Result<crate::retention_dir::RetentionDir> {
    // Never rebuild a missing data root or traverse a vendor-created link.
    let mut parent = crate::retention_dir::RetentionDir::open(data)?;
    let relative = dir.strip_prefix(data).map_err(std::io::Error::other)?;
    for level in relative {
        parent = parent.mkdir(level.to_str().ok_or(std::io::ErrorKind::InvalidInput)?)?;
    }
    Ok(parent)
}

/// Create the vendor home below an existing root and set its mode on the opened directory.
#[cfg(target_os = "linux")]
pub fn ensure_private_dir(data: &Path, dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    pinned_home_dir(data, dir)?
        .file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))
}

/// Creates `dir` and its parents, private (`0700` on unix). The
/// home of wefton's own that every host-side vendor start runs with.
#[cfg(not(target_os = "linux"))]
pub fn ensure_private_dir(_data: &Path, dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        // The mode only applies to created folders: harden the leaf
        // itself too, so a pre-existing folder is private as well.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Creates `dir` (`0700`) and ensures `dir/link_name` is wefton's own
/// symlink to `target`. A foreign file or link in that place is
/// refused, never used.
#[cfg(target_os = "linux")]
pub fn ensure_dir_and_own_link(
    data: &Path,
    dir: &Path,
    link_name: &str,
    target: &Path,
) -> std::io::Result<()> {
    let parent = pinned_home_dir(data, dir)?;
    match rustix::fs::readlinkat(parent.file(), link_name, Vec::new()) {
        Ok(there) if there.as_bytes() == target.as_os_str().as_encoded_bytes() => Ok(()),
        Err(rustix::io::Errno::NOENT) => {
            Ok(rustix::fs::symlinkat(target, parent.file(), link_name)?)
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} is not wefton's own link", dir.join(link_name).display()),
        )),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn ensure_dir_and_own_link(
    _data: &Path,
    dir: &Path,
    link_name: &str,
    target: &Path,
) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let link = dir.join(link_name);
    match std::fs::read_link(&link) {
        Ok(there) if there == target => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(target, &link)?;
        }
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} is not wefton's own link", link.display()),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod signin_home_tests {
    use super::*;

    /// All six shipped runtimes through the one override reader: the
    /// variable set resolves under it, unset falls back to HOME, and
    /// the kind matches the composition (a runtime-dir variable joins
    /// the file directly, never a folder twice).
    #[test]
    fn every_runtime_resolves_its_sign_in_through_one_reader() {
        // (runtime, override var, dir below the override, dir below HOME, file)
        let rows = [
            ("openai.codex", "CODEX_HOME", "", ".codex", "auth.json"),
            (
                "github.copilot",
                "COPILOT_HOME",
                "",
                ".copilot",
                "config.json",
            ),
            ("xai.grok", "GROK_HOME", "", ".grok", "auth.json"),
            (
                "meta.muse",
                "XDG_CONFIG_HOME",
                "muse",
                ".config/muse",
                "auth.json",
            ),
        ];
        for (runtime, var, below_var, below_home, file) in rows {
            let location = login_location(runtime).unwrap();
            assert_eq!(location.file, file, "{runtime}");
            assert_eq!(location.below_var, below_var, "{runtime}");
            assert_eq!(location.below_home, below_home, "{runtime}");
            // The kind matches the composition.
            match location.var {
                Some((name, HomeOverrideKind::RuntimeDir)) => {
                    assert_eq!(name, var);
                    assert!(location.below_var.is_empty(), "{runtime}");
                }
                Some((name, HomeOverrideKind::ParentDir)) => {
                    assert_eq!(name, var);
                    assert!(!location.below_var.is_empty(), "{runtime}");
                }
                None => panic!("{runtime} has an override"),
            }
            // No environment mutation (parallel tests share it): the
            // lookup reads through a fake getter.
            let get = |key: &str| match key {
                _ if key == var => Some(std::ffi::OsString::from("/var-test")),
                "HOME" => Some(std::ffi::OsString::from("/home-test")),
                _ => None,
            };
            assert_eq!(
                login_dir_for_runtime_with(runtime, &get),
                Some(PathBuf::from("/var-test").join(below_var)),
                "{runtime}: the override names the folder it names"
            );
            let missing = |key: &str| match key {
                "HOME" => Some(std::ffi::OsString::from("/home-test")),
                _ => None,
            };
            assert_eq!(
                login_dir_for_runtime_with(runtime, &missing),
                Some(PathBuf::from("/home-test").join(below_home)),
                "{runtime}: unset override falls back to HOME"
            );
            assert_eq!(
                login_dir_below_home(runtime, Path::new("/home-test")),
                Some(PathBuf::from("/home-test").join(below_home)),
                "{runtime}: explicit home composes the same table"
            );
            let empty = |_: &str| None;
            assert_eq!(login_dir_for_runtime_with(runtime, &empty), None);
        }
        // Runtimes without a file login have no row: agy keeps no
        // checked file, pi has no sign-in (its stamp is the route's
        // settings, read where routes are read).
        for runtime in ["google.agy", "pi.pi", "unverified.demo"] {
            assert!(login_location(runtime).is_none(), "{runtime}");
            let get = |_: &str| Some(std::ffi::OsString::from("/x"));
            assert_eq!(login_dir_for_runtime_with(runtime, &get), None);
            assert_eq!(login_dir_below_home(runtime, Path::new("/x")), None);
        }
        // The unsupported seventh runtime rides the same function.
        let get = |key: &str| match key {
            "CURSOR_CONFIG_DIR" => Some(std::ffi::OsString::from("/var-test")),
            "HOME" => Some(std::ffi::OsString::from("/home-test")),
            _ => None,
        };
        assert_eq!(
            login_dir_for_runtime_with("cursor.cursor", &get),
            Some(PathBuf::from("/var-test"))
        );
    }

    #[test]
    fn login_file_answers_only_when_present() {
        // Hand-rolled tempdir (no dev-dependencies here, and no
        // process id in this crate): the first free numbered folder,
        // removed at the end.
        let mut root = None;
        for suffix in 0..1000 {
            let candidate = std::env::temp_dir().join(format!("signin-home-{suffix}"));
            if std::fs::create_dir(&candidate).is_ok() {
                root = Some(candidate);
                break;
            }
        }
        let root = root.expect("a free signin-home-N folder");
        let dir = root.join(".grok");
        std::fs::create_dir_all(&dir).unwrap();
        let get = |key: &str| match key {
            "HOME" => Some(root.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(
            login_dir_for_runtime_with("xai.grok", &get),
            Some(dir.clone())
        );
        assert_eq!(login_file_below_home("xai.grok", &root), None);
        std::fs::write(dir.join("auth.json"), "{}").unwrap();
        assert_eq!(
            login_file_below_home("xai.grok", &root),
            Some(dir.join("auth.json"))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
