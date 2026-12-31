//! Project only the admitted vendor's file into an ephemeral guest home.
//! Hold a metadata-only descriptor until the transport exits.
use super::{VENDOR_CODEX, VENDOR_MUSE, iso_unavail, open_state_ports};
use crate::app_entry::current_policy;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd, SpawnControls};
use wefton_foundation::core_error::WeftonError;
use wefton_process::process_group::controls;

const HOME: &str = "/tmp/home";

struct Projection {
    fd: InheritedFd,
    destination: String,
}
pub(super) struct Account {
    mounts: [Projection; 2],
    env: wefton_contracts::child_env::ChildEnvironment,
}
fn unavailable() -> WeftonError {
    iso_unavail(
        "cannot confirm isolated Tier-2 sign-in",
        "無法確認 Tier-2 隔離登入設定",
    )
}

impl Projection {
    fn new(file: std::fs::File, destination: String) -> Result<Self, WeftonError> {
        let source = controls::register(file.into()).map_err(|_| unavailable())?;
        let Some(target) = controls::fd_number(&source) else {
            controls::unregister(&source);
            return Err(unavailable());
        };
        Ok(Self {
            fd: InheritedFd {
                target,
                source,
                purpose: ControlFdPurpose::MountSource,
            },
            destination,
        })
    }
}
impl Drop for Projection {
    fn drop(&mut self) {
        controls::unregister(&self.fd.source);
    }
}
pub(super) fn resolve(
    data: &Path,
    vendor: &str,
    pinned: &crate::app_entry::host_pin::PinnedBinary,
    bwrap: &Path,
    login_dir: Option<&Path>,
) -> Result<Account, WeftonError> {
    // Only pass the descriptors to an administrator-installed bubblewrap.
    if bwrap.file_name().is_none_or(|name| name != "bwrap")
        || bwrap.ancestors().any(|p| {
            !p.metadata()
                .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
        })
    {
        return Err(iso_unavail(
            "untrusted Tier-2 bubblewrap installation",
            "Tier-2 Bubblewrap 安裝來源不受信任",
        ));
    }
    let guest = Path::new(HOME);
    // Guest destinations match `account_login_env(vendor, guest)`; host
    // environment variables never shape them.
    let (dir, name) = wefton_execution_ports::person_login::person_sign_ins(
        vendor,
        guest,
        &wefton_execution_ports::person_login::PersonVars::none(),
    )
    .into_iter()
    .flat_map(|place| place.files)
    .find(|file| !file.directory)
    .and_then(|file| {
        Some((
            file.path.parent()?.to_path_buf(),
            file.path.file_name()?.to_string_lossy().into_owned(),
        ))
    })
    .ok_or_else(unavailable)?;
    let source = login_source(data, vendor, login_dir)?;
    let fd = openat2(
        CWD,
        &source,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| unavailable())?;
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(|_| unavailable())?;
    if !meta.is_file() || meta.uid() != rustix::process::geteuid().as_raw() || meta.nlink() != 1 {
        return Err(unavailable());
    }
    let file = if wefton_isolation_backends::login_holder::is_stripped_copy(vendor) {
        use std::io::{Read, Seek, SeekFrom, Write};
        let mut raw = Vec::new();
        const MAX_AUTH_BYTES: u64 = 1024 * 1024;
        if meta.len() > MAX_AUTH_BYTES {
            return Err(unavailable());
        }
        (&mut file)
            .take(MAX_AUTH_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|_| unavailable())?;
        if raw.len() as u64 > MAX_AUTH_BYTES {
            return Err(unavailable());
        }
        let stripped = wefton_isolation_backends::login_holder::strip_refresh_bytes(
            vendor,
            name.as_str(),
            &raw,
        );
        let mut anon = tempfile::tempfile().map_err(|_| unavailable())?;
        {
            use std::os::unix::fs::PermissionsExt;
            anon.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|_| unavailable())?;
        }
        anon.write_all(&stripped).map_err(|_| unavailable())?;
        anon.seek(SeekFrom::Start(0)).map_err(|_| unavailable())?;
        anon
    } else {
        file
    };
    let mut env = wefton_transports::account_login::account_login_env(vendor, guest);
    if vendor == "google.agy" {
        env.insert(
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_owned(),
            "1".to_owned(),
        );
    }
    // The tier2 guest reads wefton's own Muse
    // sign-in like every seat, so its config base is the projected
    // folder's parent, never the person's config home.
    if vendor == VENDOR_MUSE
        && let Some(base) = dir.parent()
    {
        env.insert(
            "XDG_CONFIG_HOME".to_owned(),
            base.to_string_lossy().into_owned(),
        );
    }
    Ok(Account {
        mounts: [
            Projection::new(file, dir.join(name).to_string_lossy().into_owned())?,
            Projection::new(
                std::fs::File::open(pinned.launch()).map_err(|_| unavailable())?,
                super::GUEST_VENDOR_BIN.into(),
            )?,
        ],
        env,
    })
}

/// Pick the sign-in file the Tier-2 pass will open: the recorded Codex
/// selection, the gate-chosen account, or wefton's own store. A stale
/// outside pair fails HERE, before `resolve` opens anything.
fn login_source(
    data: &Path,
    vendor: &str,
    login_dir: Option<&Path>,
) -> Result<PathBuf, WeftonError> {
    let selected = if vendor == VENDOR_CODEX {
        let ports = open_state_ports(data)?;
        current_policy::codex_sign_in_file(ports.filesystem())
            .map_err(|_| unavailable())?
            .map(PathBuf::from)
    } else {
        None
    };
    // The account the gate chose from the pool wins over the automatic one.
    // A chosen account resolves its login from its own folder only: nothing
    // of the person's ambient environment is mixed in.
    let chosen = match login_dir {
        Some(home) => Some(
            wefton_execution_ports::person_login::person_sign_ins(
                vendor,
                home,
                &wefton_execution_ports::person_login::PersonVars::none(),
            )
            .into_iter()
            .flat_map(|place| place.files)
            .find(|file| !file.directory)
            .map(|file| file.path)
            .ok_or_else(unavailable)?,
        ),
        None => selected,
    };
    let source = match chosen {
        Some(path) => path,
        None => {
            if wefton_isolation_backends::login_holder::check_rights(data, vendor).is_err() {
                return Err(unavailable());
            }
            wefton_execution_ports::person_login::wefton_login_primary_file(vendor, data)
                .ok_or_else(unavailable)?
        }
    };
    if !source.is_absolute() {
        return Err(unavailable());
    }
    Ok(source)
}

impl Account {
    pub(super) fn append(&self, argv: &mut Vec<String>, controls: &mut SpawnControls) {
        for (name, value) in &self.env {
            argv.extend(["--setenv".into(), name.clone(), value.clone()]);
        }
        for mount in &self.mounts {
            controls.inherited_fds.push(mount.fd.clone());
            argv.extend([
                "--ro-bind-fd".into(),
                mount.fd.target.to_string(),
                mount.destination.clone(),
            ]);
        }
    }
}

#[cfg(test)]
mod tests {
    /// A stale outside pair fails the Tier-2
    /// login selection, before `resolve` opens anything. The decoy is a
    /// fifo: opening it blocks, so a regression that reads before
    /// refusing hangs the attempt and the bounded wait turns red.
    #[allow(unsafe_code)]
    #[test]
    fn tier2_codex_stale_outside_pair_refuses_without_opening_the_decoy() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let fakehome = tmp.path().join("fakehome");
        let decoy = fakehome.join(".codex/auth.json");
        std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        let raw = std::ffi::CString::new(decoy.to_str().unwrap()).unwrap();
        // SAFETY: the path is a fresh NUL-free CString in our own tempdir.
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({
                "codexSignInFile": decoy.to_str().unwrap(),
                "codexSignInApprovedFile": decoy.to_str().unwrap(),
            })
            .to_string(),
        )
        .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let context = data.clone();
        std::thread::spawn(move || {
            let _ = send.send(super::login_source(&context, "openai.codex", None).unwrap_err());
        });
        let error = receive
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the refusal must not open the decoy (a fifo blocks)");
        assert!(
            error.message.contains("Tier-2"),
            "Tier-2 refuses without a usable sign-in: {error:?}"
        );
        // The decoy stands untouched: still a fifo, never replaced.
        use std::os::unix::fs::FileTypeExt;
        assert!(
            std::fs::symlink_metadata(&decoy)
                .unwrap()
                .file_type()
                .is_fifo(),
            "the decoy must not be opened"
        );
        // Positive control: no stale pair, own store present and private.
        let clean = tmp.path().join("clean");
        let store = clean.join("logins/openai.codex");
        std::fs::create_dir_all(&store).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(clean.join("logins"), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o700)).unwrap();
            let holder = store.join("auth.json");
            std::fs::write(&holder, b"{}").unwrap();
            std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let source = super::login_source(&clean, "openai.codex", None).unwrap();
        assert_eq!(source, store.join("auth.json"));
    }
}
