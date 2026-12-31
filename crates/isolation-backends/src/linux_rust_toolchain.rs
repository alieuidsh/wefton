//! Host-installed Rust tools and the public Cargo cache projected into Linux guests.
use sha2::Digest;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const GUEST_ROOT: &str = "/opt/wefton/rust";
const GUEST_BIN: &str = "/opt/wefton/rust/bin";
pub const SCRATCH: &str = "/tmp/wefton-cargo";
const CARGO_HOME: &str = "/tmp/wefton-cargo/home";
pub(crate) const CARGO_TARGET: &str = "/tmp/wefton-cargo/target";
const CRATES_IO_SPARSE: [&str; 2] = [
    "index.crates.io-1949cf8c6b5b557f",
    "index.crates.io-6f17d22bba15001f",
];

pub struct RustToolchain {
    home: Option<PathBuf>,
    sysroot: Option<PathBuf>,
    registry: Vec<(PathBuf, PathBuf)>,
    target: Option<wefton_host_state::cargo_targets::CargoTarget>,
    /// The host folder that the sandbox has at [`SCRATCH`].
    scratch_source: Option<PathBuf>,
    scratch: Option<wefton_host_state::scratch::Scratch>,
}

impl RustToolchain {
    pub fn installed() -> Option<Self> {
        let home = std::env::home_dir().and_then(|path| path.canonicalize().ok());
        let sysroot = home.as_deref().and_then(rustup_sysroot);
        (sysroot.is_some() || has_tools(Path::new("/usr/bin"))).then_some(Self {
            home,
            sysroot,
            registry: Vec::new(),
            target: None,
            scratch_source: None,
            scratch: None,
        })
    }

    pub fn has_clippy(&self) -> bool {
        let bin = self
            .sysroot
            .as_deref()
            .map_or_else(|| PathBuf::from("/usr/bin"), |root| root.join("bin"));
        has_executables(&bin, &["cargo-clippy", "clippy-driver"])
    }

    pub fn has_fmt(&self) -> bool {
        let bin = self
            .sysroot
            .as_deref()
            .map_or_else(|| PathBuf::from("/usr/bin"), |root| root.join("bin"));
        has_executables(&bin, &["cargo-fmt", "rustfmt"])
    }

    pub fn rustc_version(&self) -> Option<String> {
        let rustc = self
            .sysroot
            .as_deref()
            .map_or_else(|| PathBuf::from("/usr/bin/rustc"), |r| r.join("bin/rustc"));
        let output = std::process::Command::new(rustc)
            .arg("--version")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let version = String::from_utf8(output.stdout).ok()?;
        let trimmed = version.trim().to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub fn has_target(&self, target: &str) -> bool {
        valid_target_name(target)
            && self.sysroot().is_some_and(|root| {
                target_lib_present(&root.join("lib/rustlib").join(target).join("lib"))
            })
    }

    pub fn target_digest(&self, target: &str) -> Option<String> {
        if !self.has_target(target) {
            return None;
        }
        let version = self.rustc_version().unwrap_or_default();
        let source = self.sysroot()?.to_str()?;
        let mut digest = sha2::Sha256::new();
        digest.update(b"wefton-rust-target-v1\0");
        digest.update(target.as_bytes());
        digest.update(b"\0");
        digest.update(version.as_bytes());
        digest.update(b"\0");
        digest.update(source.as_bytes());
        Some(
            digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        )
    }

    /// Admit read-only Rust sources for an isolated worker or check.
    pub fn project<'a>(
        mut self,
        workspace: &Path,
        data_dir: Option<&Path>,
        masks: impl Iterator<Item = (&'a Path, bool)> + Clone,
    ) -> Option<Self> {
        let masked = |path: &Path| {
            masks
                .clone()
                .any(|(target, _)| target.starts_with(path) || path.starts_with(target))
        };
        if masked(Path::new(GUEST_ROOT)) || masked(Path::new(SCRATCH)) {
            return None;
        }
        let Some(home) = &self.home else {
            return Some(self);
        };
        let workspace = workspace.canonicalize().ok()?;
        // The closed home is one mask over the whole home. What is bound here is
        // declared by wefton and read-only, so that mask does not speak against
        // it; a mask on anything narrower still does.
        let closed = home.clone();
        let allowed = |source: &Path, coarse: &Path| {
            !source.starts_with(&workspace)
                && !workspace.starts_with(source)
                && !masks.clone().any(|(target, directory)| {
                    (target.starts_with(source) || source.starts_with(target))
                        && !(directory && (target == coarse || target == closed))
                })
                && source
                    .to_str()
                    .is_some_and(|path| !path.contains(char::is_control))
                && home.to_str().is_some_and(|home| {
                    super::host_red_list::projection_allowed(home, data_dir, source)
                })
        };
        if let Some(root) = self.sysroot()
            && !allowed(root, &home.join(".rustup"))
        {
            return None;
        }

        // Expose only the public sparse index and compressed crate archives.
        // Cargo expands them into its own writable src directory. The sparse
        // index requires its public endpoint metadata, but Cargo home config
        // and private registry credentials are never part of the projection.
        let default = home.join(".cargo");
        let cargo = match std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()) {
            Some(path) => match std::path::absolute(path) {
                Ok(path) => path,
                Err(_) => return Some(self),
            },
            None => default.clone(),
        };
        for registry in CRATES_IO_SPARSE {
            let index = PathBuf::from("registry/index").join(registry);
            let config = index.join("config.json");
            let index = index.join(".cache");
            let archives = PathBuf::from("registry/cache").join(registry);
            let config_path = cargo.join(&config);
            let entries = [&index, &archives].map(|relative| cargo.join(relative));
            if entries.iter().all(|source| {
                allowed(source, &default)
                    && source.is_dir()
                    && source.canonicalize().is_ok_and(|path| path == *source)
            }) && allowed(&config_path, &default)
                && public_registry_config(&config_path)
            {
                let sources = entries.into_iter().chain([config_path]);
                let targets =
                    [index, archives, config].map(|relative| Path::new(CARGO_HOME).join(relative));
                self.registry.extend(sources.zip(targets));
            }
        }
        Some(self)
    }

    pub fn has_public_cache(&self) -> bool {
        !self.registry.is_empty()
    }

    pub(crate) fn binds(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.sysroot()
            .map(|root| (root, Path::new(GUEST_ROOT)))
            .into_iter()
            .chain(
                self.registry
                    .iter()
                    .map(|(source, target)| (source.as_path(), target.as_path())),
            )
    }

    pub fn sysroot(&self) -> Option<&Path> {
        self.sysroot.as_deref()
    }

    pub fn path(&self, base: &str) -> String {
        match self.sysroot {
            Some(_) => format!("{GUEST_BIN}:{base}"),
            None => base.into(),
        }
    }

    pub fn prepare_target(
        &mut self,
        data: &Path,
        project: &str,
        worktree: &Path,
        deadline: std::time::Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        self.target = Some(wefton_host_state::cargo_targets::prepare_for_turn(
            data, project, worktree, deadline, cancelled,
        )?);
        Ok(())
    }

    pub fn target(&self) -> Option<&wefton_host_state::cargo_targets::CargoTarget> {
        self.target.as_ref()
    }

    pub fn target_control(&self) -> io::Result<Option<TargetControl>> {
        use wefton_process::process_group::controls::register;
        self.target()
            .map(|target| {
                let fd = target.lease().try_clone_to_owned()?;
                let target = fd.as_raw_fd().try_into().map_err(io::Error::other)?;
                let source = register(fd)?;
                Ok(TargetControl(
                    wefton_execution_ports::process::InheritedFd {
                        target,
                        source,
                        purpose: wefton_execution_ports::process::ControlFdPurpose::MountSource,
                    },
                ))
            })
            .transpose()
    }

    /// Make this start's scratch folder for `space`, on the disk.
    pub fn with_scratch(self, data: &Path, project: &str, space: &str) -> io::Result<Self> {
        Ok(self.hold_scratch(wefton_host_state::scratch::create(data, project, space)?))
    }

    pub fn with_private_build_scratch(
        self,
        data: &Path,
        project: &str,
        space: &str,
    ) -> io::Result<Self> {
        Ok(self.hold_scratch(wefton_host_state::scratch::create_build(
            data, project, space,
        )?))
    }

    fn hold_scratch(mut self, scratch: wefton_host_state::scratch::Scratch) -> Self {
        self.scratch_source = Some(scratch.path().to_path_buf());
        self.scratch = Some(scratch);
        self
    }

    pub fn scratch_source(&self) -> Option<&Path> {
        self.scratch_source.as_deref()
    }

    pub fn private_build_scratch(&self) -> Option<PathBuf> {
        if self.target.is_some() {
            return None;
        }
        Some(
            self.scratch_source()?
                .join(Path::new(CARGO_TARGET).file_name()?),
        )
    }

    /// Hand the folder to whoever lives as long as the sandbox does.
    pub fn take_scratch(&mut self) -> Option<wefton_host_state::scratch::Scratch> {
        self.scratch.take()
    }

    pub fn append_mounts(&self, args: &mut Vec<String>) -> io::Result<()> {
        let source = self
            .scratch_source()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        self.append_scratch_mounts(args, source)
    }

    /// The mounts of a check, with `scratch` as its scratch folder.
    pub fn append_scratch_mounts(&self, args: &mut Vec<String>, scratch: &Path) -> io::Result<()> {
        Self::append_plain_scratch(args, scratch)?;
        self.append_registry_mounts(args)
    }

    /// The room to write alone, with `scratch` as its folder: every check
    /// gets one, Rust or not.
    pub fn append_plain_scratch(args: &mut Vec<String>, scratch: &Path) -> io::Result<()> {
        let scratch = scratch
            .to_str()
            .filter(|path| !path.contains(char::is_control))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        args.extend(["--bind".into(), scratch.into(), SCRATCH.into()]);
        args.extend(["--dir", CARGO_HOME, "--dir", CARGO_TARGET].map(str::to_owned));
        Ok(())
    }

    /// The registry rows of an installed toolchain.
    pub fn append_registry_mounts(&self, args: &mut Vec<String>) -> io::Result<()> {
        for (source, target) in self.binds() {
            args.extend([
                "--ro-bind".into(),
                source.to_str().expect("validated Rust mount source").into(),
                target.to_str().expect("Rust mount target is UTF-8").into(),
            ]);
        }
        Ok(())
    }

    pub fn append_target_mount(args: &mut Vec<String>, source: &Path, fd: u32) -> io::Result<()> {
        let source = source
            .to_str()
            .filter(|path| !path.contains(char::is_control))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        args.extend([
            "--bind".into(),
            source.into(),
            CARGO_TARGET.into(),
            "--sync-fd".into(),
            fd.to_string(),
        ]);
        Ok(())
    }
    pub fn append_env(args: &mut Vec<String>) {
        for (name, value) in [
            ("CARGO_HOME", CARGO_HOME),
            ("CARGO_TARGET_DIR", CARGO_TARGET),
            ("CARGO_NET_OFFLINE", "true"),
            ("TMPDIR", SCRATCH),
        ] {
            args.extend(["--setenv".into(), name.into(), value.into()]);
        }
    }
}

/// Whether the target names one entry in the toolchain's rustlib directory.
pub fn valid_target_name(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 64
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn target_lib_present(dir: &Path) -> bool {
    let Ok(canonical) = dir.canonicalize() else {
        return false;
    };
    if canonical != dir || !canonical.is_dir() {
        return false;
    }
    std::fs::read_dir(&canonical).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("libstd-") && name.ends_with(".rlib"))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
    })
}

fn is_executable_regular(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
        && path.canonicalize().is_ok_and(|canonical| canonical == path)
}

fn has_executables(bin: &Path, tools: &[&str]) -> bool {
    tools
        .iter()
        .all(|tool| is_executable_regular(&bin.join(tool)))
}

/// Why a turn or check of `workspace` would get no Rust tools, if it would.
pub fn missing_reason(workspace: &Path, data_dir: &Path) -> Option<&'static str> {
    let Some(toolchain) = RustToolchain::installed() else {
        return Some("no_default_toolchain");
    };
    toolchain
        .project(workspace, Some(data_dir), std::iter::empty())
        .is_none()
        .then_some("toolchain_not_admitted")
}

pub fn verify_cargo_mount(
    wrapper_pid: u32,
    expected: &wefton_host_state::cargo_targets::TargetMountExpectation,
    deadline: std::time::Instant,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    let until = deadline.min(std::time::Instant::now() + std::time::Duration::from_secs(5));
    let guest = CARGO_TARGET.trim_start_matches('/');
    loop {
        // The launched process is the scope's holder, bubblewrap its child
        // and the sandbox below that: look a few generations down.
        let mut parents = vec![wrapper_pid.to_string()];
        for _ in 0..3 {
            let children: Vec<String> = parents
                .iter()
                .filter_map(|pid| {
                    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).ok()
                })
                .flat_map(|text| {
                    text.split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .collect();
            for child in &children {
                let mounted = Path::new(&format!("/proc/{child}/root")).join(guest);
                if std::fs::symlink_metadata(&mounted).is_ok_and(|meta| {
                    meta.is_dir() && meta.dev() == expected.dev && meta.ino() == expected.ino
                }) {
                    return true;
                }
            }
            parents = children;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

pub struct TargetControl(pub wefton_execution_ports::process::InheritedFd);

impl Drop for TargetControl {
    fn drop(&mut self) {
        wefton_process::process_group::controls::unregister(&self.0.source);
    }
}

fn public_registry_config(path: &Path) -> bool {
    let Some(text) = read_small_file(path) else {
        return false;
    };
    let Some(entries) = text
        .trim()
        .strip_prefix('{')
        .and_then(|text| text.strip_suffix('}'))
    else {
        return false;
    };
    // Check every raw field so duplicate or unknown fields cannot hide extra
    // contents in a host file that will be visible verbatim in the guest.
    let public_fields = [
        (r#""dl""#, r#""https://static.crates.io/crates""#),
        (r#""api""#, r#""https://crates.io""#),
        (r#""auth-required""#, "false"),
    ];
    let mut seen = [false; 3];
    for entry in entries.split(',') {
        let Some((key, value)) = entry.split_once(':') else {
            return false;
        };
        let field = (key.trim(), value.trim());
        let Some(position) = public_fields.iter().position(|known| *known == field) else {
            return false;
        };
        if std::mem::replace(&mut seen[position], true) {
            return false;
        }
    }
    seen[0]
}

fn read_small_file(path: &Path) -> Option<String> {
    const MAX_BYTES: u64 = 16 * 1024;
    if path.canonicalize().ok()? != path {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_BYTES).then_some(text)
}

fn rustup_sysroot(home: &Path) -> Option<PathBuf> {
    let rustup = home.join(".rustup");
    // Read the host default without executing rustup or honoring a repo override.
    let text = read_small_file(&rustup.join("settings.toml"))?;
    let name = text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == "default_toolchain").then_some(value.trim())
        })?
        .strip_prefix('"')?
        .strip_suffix('"')?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        || matches!(name, "." | "..")
    {
        return None;
    }
    let root = rustup.join("toolchains").join(name);
    if root.canonicalize().ok()? != root
        || root.to_str()?.chars().any(char::is_control)
        || !has_tools(&root.join("bin"))
        || !root.join("lib/rustlib").is_dir()
        || root.join("lib").canonicalize().ok()? != root.join("lib")
    {
        return None;
    }
    Some(root)
}

fn has_tools(bin: &Path) -> bool {
    has_executables(bin, &["cargo", "rustc"])
}

#[test]
fn custom_cargo_home_projects_only_unmasked_public_cache() {
    use std::fs;
    if std::env::var_os("WEFTON_TEST_CUSTOM_CARGO").is_none() {
        let fixture = crate::test_scratch::Scratch::new("custom-cargo").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("custom_cargo_home_projects_only_unmasked_public_cache")
            .env("WEFTON_TEST_CUSTOM_CARGO", "1")
            .env("CARGO_HOME", fixture.join("custom"))
            .env("HOME", fixture.as_ref())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let home = std::env::home_dir().unwrap();
    let cargo = home.join("custom");
    let work = home.join("work");
    fs::create_dir(&work).unwrap();
    let index = cargo.join("registry/index").join(CRATES_IO_SPARSE[0]);
    fs::create_dir_all(index.join(".cache")).unwrap();
    fs::create_dir_all(cargo.join("registry/cache").join(CRATES_IO_SPARSE[0])).unwrap();
    fs::write(
        index.join("config.json"),
        r#"{"dl":"https://static.crates.io/crates","api":"https://crates.io"}"#,
    )
    .unwrap();
    let project = |mask: &Path| {
        RustToolchain {
            home: Some(home.clone()),
            sysroot: None,
            registry: vec![],
            target: None,
            scratch_source: None,
            scratch: None,
        }
        .project(&work, None, std::iter::once((mask, true)))
        .unwrap()
    };
    let projected = project(&home.join(".cargo"));
    assert_eq!(projected.registry.len(), 3);
    assert!(
        projected
            .binds()
            .all(|(source, _)| source.starts_with(cargo.join("registry")))
    );
    assert!(project(&cargo).registry.is_empty());
    fs::write(index.join("config.json"), "{}").unwrap();
    assert!(project(&work).registry.is_empty());
}

#[test]
fn cargo_environment_leaves_parallelism_to_the_toolchain() {
    let mut args = Vec::new();
    RustToolchain::append_env(&mut args);
    assert!(
        args.iter()
            .all(|arg| !matches!(arg.as_str(), "CARGO_BUILD_JOBS" | "RAYON_NUM_THREADS"))
    );
}

#[test]
fn cross_targets_are_confined_to_the_projected_sysroot() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let scratch = crate::test_scratch::Scratch::new("rust-target").unwrap();
    let home = scratch.as_ref().canonicalize().unwrap();
    let root = home.join(".rustup/toolchains/stable");
    let work = home.join("work");
    fs::create_dir(&work).unwrap();
    fs::create_dir_all(root.join("lib/rustlib")).unwrap();
    let tc = RustToolchain {
        home: Some(home.clone()),
        sysroot: Some(root.clone()),
        registry: vec![],
        target: None,
        scratch_source: None,
        scratch: None,
    }
    .project(&work, None, std::iter::empty())
    .unwrap();
    let target = "x86_64-pc-windows-msvc";
    let dir = root.join("lib/rustlib").join(target).join("lib");
    let outside = home.join("other");
    fs::create_dir(&outside).unwrap();
    let lib = "libstd-fake.rlib";
    fs::write(outside.join(lib), b"").unwrap();
    for case in [
        "missing",
        "redirected directory",
        "redirected file",
        "installed",
    ] {
        match case {
            "missing" => fs::create_dir_all(dir.parent().unwrap()).unwrap(),
            "redirected directory" => symlink(&outside, &dir).unwrap(),
            "redirected file" => {
                fs::remove_file(&dir).unwrap();
                fs::create_dir(&dir).unwrap();
                symlink(outside.join(lib), dir.join(lib)).unwrap();
            }
            _ => {
                fs::remove_file(dir.join(lib)).unwrap();
                fs::write(dir.join(lib), b"").unwrap();
            }
        }
        assert_eq!(tc.has_target(target), case == "installed", "{case}");
        if case != "installed" {
            assert_eq!(tc.target_digest(target), None);
        }
        let mut args = vec![];
        tc.append_scratch_mounts(&mut args, &home).unwrap();
        let binds = args
            .windows(3)
            .filter(|w| w[0] == "--ro-bind")
            .map(|w| (&w[1], &w[2]))
            .collect::<Vec<_>>();
        assert_eq!(binds.len(), tc.binds().count());
        assert!(binds.iter().all(|(source, dest)| {
            tc.binds()
                .any(|(s, d)| s == Path::new(source) && d == Path::new(dest))
        }));
    }
}

/// The closed home hides the user's files; what wefton brings in by its own
/// declared way (the toolchain and the public registry cache, read-only) is no
/// opening of it, and nothing else of the home comes with them.
#[test]
fn real_iso_a_closed_home_still_brings_the_rust_tools() {
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "linux_rust_toolchain::real_iso_a_closed_home_still_brings_the_rust_tools",
    ) {
        return;
    }
    use std::process::Command;
    let home = std::env::home_dir().unwrap().canonicalize().unwrap();
    // Both folders go with this one, also when a step below fails.
    let scratch = wefton_testkit::TempDir::new("wefton-rust-closed");
    let work = scratch.join("work");
    let lock = include_str!("../../../Cargo.lock");
    let version = lock
        .split("name = \"itoa\"\nversion = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("a registry crate of this workspace");
    for (file, text) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n".to_owned(),
        ),
        (
            "a/Cargo.toml",
            format!(
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nitoa = \"={version}\"\n"
            ),
        ),
        (
            "a/src/lib.rs",
            "pub fn text() -> String { itoa::Buffer::new().format(7).to_owned() }\n".to_owned(),
        ),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\na = { path = \"../a\" }\n".to_owned(),
        ),
        ("b/src/lib.rs", "pub use a::text;\n".to_owned()),
    ] {
        let path = work.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    // As a turn's plan has it: the whole home is one mask.
    let toolchain = RustToolchain::installed()
        .expect("this host has a Rust toolchain")
        .project(&work, None, std::iter::once((home.as_path(), true)))
        .expect("a closed home must not take the Rust tools away");
    assert!(toolchain.sysroot().is_some() && toolchain.has_public_cache());
    let mut args: Vec<String> = ["--die-with-parent", "--unshare-pid", "--unshare-net"]
        .map(str::to_owned)
        .to_vec();
    for path in ["/usr", "/bin", "/lib", "/lib64", "/etc/alternatives"] {
        if Path::new(path).exists() {
            args.extend(["--ro-bind", path, path].map(str::to_owned));
        }
    }
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(str::to_owned));
    args.extend([
        "--dir".into(),
        "/opt/wefton".into(),
        "--bind".into(),
        work.to_str().unwrap().into(),
        "/work".into(),
        "--chdir".into(),
        "/work".into(),
    ]);
    let data = scratch.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let toolchain = toolchain.with_scratch(&data, "project", "space").unwrap();
    toolchain.append_mounts(&mut args).unwrap();
    RustToolchain::append_env(&mut args);
    args.extend([
        "--setenv".into(),
        "PATH".into(),
        toolchain.path("/usr/bin:/bin"),
    ]);
    let script = format!(
        "cargo --version && rustc --version && cargo check --offline -q && test ! -e {}",
        home.display()
    );
    args.extend(["--".into(), "/bin/sh".into(), "-c".into(), script]);
    let out = Command::new("bwrap")
        .args(&args)
        .env_clear()
        .output()
        .unwrap();
    drop(toolchain);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
