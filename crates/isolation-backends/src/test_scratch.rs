use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir(), name)
    }

    /// Scratch under the system temp dir: for timing tests, whose numbers
    /// must not depend on what else the shared work disk does.
    /// (Only unit tests use it; the integration build includes this file
    /// too, where it would otherwise count as dead.)
    #[allow(dead_code)]
    pub(crate) fn new_system(name: &str) -> io::Result<Self> {
        Self::new_in(&PathBuf::from("/tmp"), name)
    }

    fn new_in(parent: &Path, name: &str) -> io::Result<Self> {
        let parent = parent.canonicalize()?;
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let suffix = format!("{name}-{:016x}", u64::from_ne_bytes(random));
        // A pathname socket under the scratch dir must stay within the
        // Unix socket limit even when the guest sees it with a prefix.
        // When the temp dir is long, use the short system temp dir.
        let parent = if parent.join(&suffix).as_os_str().len() > 70 {
            PathBuf::from("/tmp").canonicalize().unwrap_or(parent)
        } else {
            parent
        };
        let path = parent.join(suffix);
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        self
    }
}

/// Best-effort taking away of a scratch dir's run slice, if a test
/// started scopes under it: only when the slice is empty (a scope below
/// it keeps it), only the strict `wefton-pool-<16 hex>.slice` name, every
/// call bounded. Spelled out like the removal below, because this file
/// cannot name the crate in both builds; mirrors
/// `release_removed_pool_slice`. The name is read before the removal: it
/// hashes the canonical folder.
fn release_own_slice(slice: &str) {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    const SYSTEMCTL: &str = "/usr/bin/systemctl";
    if !Path::new(SYSTEMCTL).is_file() || !Path::new("/sys/fs/cgroup/cgroup.procs").is_file() {
        return;
    }
    #[allow(unsafe_code)]
    // SAFETY: geteuid only reads the process credential.
    let runtime_dir = format!("/run/user/{}", unsafe { libc::geteuid() });
    let run = |args: Vec<String>| {
        run_bounded(BoundedSpec {
            program: SYSTEMCTL.into(),
            args,
            env: [("XDG_RUNTIME_DIR".into(), runtime_dir.clone())].into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(5),
            cleanup: Duration::from_secs(1),
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        })
    };
    let show = |property: &str| -> Option<String> {
        let outcome = run(vec![
            "--user".into(),
            "show".into(),
            slice.to_owned(),
            format!("--property={property}"),
        ]);
        if outcome.timed_out || outcome.exit_code() != Some(0) {
            return None;
        }
        String::from_utf8(outcome.stdout)
            .ok()?
            .strip_prefix(&format!("{property}="))?
            .split_whitespace()
            .next()
            .map(str::to_owned)
    };
    // Gone is inactive without drop-ins (a stopped and reverted slice
    // stays `loaded` as an inactive ghost); inactive with drop-ins still
    // needs its revert, like in `release_removed_pool_slice`.
    if show("ActiveState").as_deref() != Some("active") {
        if show("DropInPaths").is_some_and(|paths| !paths.trim().is_empty()) {
            run(vec!["--user".into(), "revert".into(), slice.to_owned()]);
        }
        return;
    }
    let cgroup = show("ControlGroup").unwrap_or_default();
    if cgroup.trim().is_empty() {
        return;
    }
    let dir = Path::new("/sys/fs/cgroup").join(cgroup.trim().trim_start_matches('/'));
    let mut pending = vec![dir];
    if let Some(first) = pending.first()
        && let Ok(entries) = std::fs::read_dir(first)
    {
        for entry in entries.flatten().take(4096) {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    for dir in pending {
        match std::fs::read(dir.join("cgroup.procs")) {
            Ok(bytes) if bytes.iter().all(|byte| byte.is_ascii_whitespace()) => {}
            _ => return,
        }
    }
    for verb in ["stop", "revert"] {
        run(vec!["--user".into(), verb.into(), slice.to_owned()]);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // The name first, while the dir still exists (it hashes the
        // canonical folder); then the dir; then the slice, like every
        // removed installation.
        let canonical = std::fs::canonicalize(&self.0).unwrap_or_else(|_| self.0.clone());
        let hex = wefton_foundation::sha256_hex(canonical.as_os_str().as_encoded_bytes());
        let slice = (hex.len() >= 16).then(|| format!("wefton-pool-{}.slice", &hex[..16]));
        // This file compiles both into the library and into the integration
        // tests, so neither `crate::` nor the crate name resolves in both:
        // the removal is spelled out (see `home_view::remove_copy_tree`). A
        // scratch dir may hold read-only judged copies, which a plain
        // removal would fail to take.
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![self.0.clone()];
        while let Some(path) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                let child = entry.path();
                if entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
                {
                    let _ =
                        std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o700));
                    stack.push(child);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
        if let Some(slice) = slice {
            release_own_slice(&slice);
        }
    }
}
