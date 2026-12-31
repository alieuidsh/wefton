use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};

pub(crate) const RUNTIMES: [&str; 5] = [
    "openai.codex",
    "meta.muse",
    "xai.grok",
    "github.copilot",
    "google.agy",
];

/// Whether a launch of this runtime reads the host's login. Only pi does not:
/// it runs on an API route, never on a vendor login, so its launch must not
/// resolve or pass a login home. Every other runtime may have one, also one a
/// person admitted, whose login place stands in its own manifest and in no
/// table here.
pub fn runtime_takes_host_login(runtime: &str) -> bool {
    runtime != "pi.pi"
}

/// The person's folder variables for one login lookup, threaded from the
/// launching process (daemon or command). Resolved by the one sign-in
/// function; nothing here joins a home itself.
pub(crate) use wefton_execution_ports::person_login::PersonVars;
use wefton_execution_ports::person_login::{
    person_sign_ins, wefton_login, wefton_login_dir, wefton_login_files,
};

/// Login paths for a runtime: the ACP manifest login dir when declared,
/// otherwise the bindable entries of the one sign-in function (the folder
/// for Codex and Antigravity, the files for the rest). Exactly one place
/// is right: when the person's environment names a folder, the home
/// default is not also returned.
pub fn login_paths(runtime: &str, home: &Path, vars: &PersonVars) -> Vec<(PathBuf, bool)> {
    if let Some(manifest) = wefton_transports::acp_manifest::manifest_for(runtime)
        && let Some(relative) = wefton_transports::acp_manifest::login_relative_dir(&manifest)
    {
        return vec![(home.join(relative), true)];
    }
    let places = person_sign_ins(runtime, home, vars);
    match canonical_runtime_id(runtime).as_str() {
        "openai.codex" | "google.agy" => places
            .into_iter()
            .map(|place| (place.folder, true))
            .collect(),
        "meta.muse" | "xai.grok" | "github.copilot" => places
            .into_iter()
            .flat_map(|place| place.files)
            .map(|file| (file.path, file.directory))
            .collect(),
        _ => Vec::new(),
    }
}

/// Wefton's own sign-in files for `runtime` inside `data_dir`, as
/// `(parent_dir, file_name)` pairs. Never looks at `$HOME`.
pub fn login_candidates(runtime: &str, data_dir: &Path) -> Vec<(PathBuf, String)> {
    wefton_login_files(runtime, data_dir)
        .into_iter()
        .filter_map(|path| {
            let parent = path.parent()?.to_path_buf();
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some((parent, name))
        })
        .collect()
}

/// Folders that stay covered in every host view and can never be
/// opened into a sandbox. The person's own terminal sign-in folders stay
/// masked so no agent can ever see them through `/host`.
pub(crate) fn mask_paths_for(runtime: &str, home: &Path, vars: &PersonVars) -> Vec<PathBuf> {
    person_sign_ins(runtime, home, vars)
        .into_iter()
        .map(|place| place.folder)
        .collect()
}

pub(crate) fn paths(runtime: &str) -> &'static [(&'static str, bool)] {
    match canonical_runtime_id(runtime).as_str() {
        "openai.codex" => &[(".codex", true)],
        "meta.muse" => &[
            (".config/muse", true),
            (".local/share/muse/model-catalog", true),
        ],
        "xai.grok" => &[(".grok/auth.json", false)],
        "github.copilot" => &[(".copilot/config.json", false)],
        "google.agy" => &[(".gemini/antigravity-cli", true)],
        _ => &[],
    }
}

/// Folders that stay covered in every host view and can never be
/// opened into a sandbox. Mounts carry only the sign-in file, but
/// masks cover the whole login folder: nothing beside the file is
/// ever visible, and a home opening can never put the folder back.
/// Meta's own folder and the person's config folder both stay covered
/// here.
pub(crate) fn mask_paths(runtime: &str) -> &'static [(&'static str, bool)] {
    match canonical_runtime_id(runtime).as_str() {
        "xai.grok" => &[(".grok", true)],
        "github.copilot" => &[(".copilot", true)],
        "meta.muse" => &[
            (".config/muse", true),
            (".local/share/muse/model-catalog", true),
        ],
        _ => paths(runtime),
    }
}

#[allow(unsafe_code)]
pub(crate) fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

#[allow(unsafe_code)]
pub(crate) fn present(path: &Path, directory: bool, uid: u32) -> Result<bool, &'static str> {
    let text = path.to_str().ok_or("linux_login_path_invalid")?;
    if !text.starts_with('/')
        || text.starts_with("//")
        || text.contains(['\0', '\n', '\r', '\t', '\\'])
        || text.split('/').any(|part| matches!(part, "." | ".."))
    {
        return Err("linux_login_path_invalid");
    }
    let mut parent = File::open("/").map_err(|_| "linux_login_path_unconfirmed")?;
    let mut parts = path.iter().skip(1).peekable();
    while let Some(part) = parts.next() {
        let part = CString::new(part.as_bytes()).map_err(|_| "linux_login_path_invalid")?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                part.as_ptr(),
                libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return if io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
                Ok(false)
            } else {
                Err("linux_login_path_unconfirmed")
            };
        }
        let entry = unsafe { File::from_raw_fd(fd) };
        let metadata = entry
            .metadata()
            .map_err(|_| "linux_login_path_unconfirmed")?;
        if metadata.file_type().is_symlink() {
            return Err("linux_login_symlink");
        }
        if parts.peek().is_some() {
            if !metadata.is_dir() {
                return Err("linux_login_path_invalid");
            }
            parent = entry;
        } else {
            if metadata.uid() != uid {
                return Err("linux_login_uid_mismatch");
            }
            if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
                return Err("linux_login_path_invalid");
            }
        }
    }
    Ok(true)
}

/// Wefton's own Antigravity sign-in folder (`<data_dir>/logins/google.agy`),
/// checked to be a private directory owned by the effective user with no
/// symlinks.
pub fn antigravity_dir(data_dir: &Path) -> Result<PathBuf, &'static str> {
    let dir = wefton_login_dir("google.agy", data_dir).ok_or("linux_login_path_unconfirmed")?;
    if present(&dir, true, uid())? {
        Ok(dir)
    } else {
        Err("linux_login_path_unconfirmed")
    }
}

pub(crate) const AGY_TOKENS: [&str; 2] = [
    "antigravity-oauth-token-unified",
    "antigravity-oauth-token-unified-session",
];

#[cfg(test)]
pub(crate) fn binds(
    runtime: &str,
    home: &Path,
    uid: u32,
    vars: &PersonVars,
) -> Result<Vec<LinuxBind>, &'static str> {
    binds_for_manifest(runtime, home, uid, None, None, vars)
}

/// Build login mounts from an admitted manifest when the
/// caller carries one; otherwise fall back to embedded/static paths.
pub(crate) fn binds_for_manifest(
    runtime: &str,
    home: &Path,
    uid: u32,
    manifest: Option<&wefton_transports::acp_manifest::AcpManifest>,
    data: Option<&Path>,
    vars: &PersonVars,
) -> Result<Vec<LinuxBind>, &'static str> {
    use wefton_transports::acp_manifest::{LOGIN_DIR, STATE_DIR, Tier, login_relative_dir};
    // A community directory describes a guest location only. Never fall
    // through to the host-home lookup, even when the store is absent.
    if let Some(m) = manifest {
        if m.id != runtime || (m.tier == Tier::Community) != runtime.starts_with("unverified.") {
            return Err("linux_login_path_invalid");
        }
        if m.tier == Tier::Community {
            let Some(relative) = login_relative_dir(m) else {
                return Ok(vec![]);
            };
            let source = wefton_host_state::community_store::existing(
                data.ok_or("community_login_required")?,
                runtime,
            )?;
            if !present(&source, true, uid)? {
                return Err("community_login_required");
            }
            return Ok([
                PathBuf::from(LOGIN_DIR),
                Path::new(STATE_DIR).join(relative),
            ]
            .map(|destination| LinuxBind {
                source_identity: format!("acp-login:{}", source.display()),
                source: source.clone(),
                destination,
                access: LinuxMountAccess::ReadWrite,
            })
            .into());
        }
    }
    // Seat-copy and exclusive-loan vendors mount nothing here: their copies
    // are seeded privately by `login_holder`. agy (`SharedReadOnly`) binds
    // its two token files read-only from `<data_dir>/logins/google.agy/`.
    if crate::login_holder::uses_seat_copies(runtime) {
        return Ok(Vec::new());
    }
    let mut mounts = Vec::new();
    if manifest.is_none()
        && canonical_runtime_id(runtime) == "google.agy"
        && let Some(data_dir) = data
    {
        for path in wefton_login_files("google.agy", data_dir) {
            if present(&path, false, uid)? {
                mounts.push(LinuxBind {
                    source_identity: path.to_string_lossy().into_owned(),
                    source: path.clone(),
                    destination: path,
                    access: LinuxMountAccess::ReadOnly,
                });
            }
        }
        return Ok(mounts);
    }
    let login: Vec<(PathBuf, bool)> =
        match manifest.and_then(wefton_transports::acp_manifest::login_relative_dir) {
            Some(relative) => vec![(home.join(relative), true)],
            None => login_paths(runtime, home, vars),
        };
    for (path, directory) in login {
        if present(&path, directory, uid)? {
            let (source_identity, destination) = if manifest.is_some() {
                (
                    format!("acp-login:{}", path.display()),
                    PathBuf::from(LOGIN_DIR),
                )
            } else {
                (path.to_string_lossy().into_owned(), path.clone())
            };
            mounts.push(LinuxBind {
                source_identity,
                source: path,
                destination,
                access: LinuxMountAccess::ReadWrite,
            });
        }
    }
    Ok(mounts)
}

/// The data root remains masked. Only the selected community runtime's
/// private store is eligible for projection by an ACP authorization.
pub fn community_store_bind(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    root: &Path,
    bind: &LinuxBind,
) -> bool {
    request.mode == "acp"
        && is_bind(bind)
        && bind.source_identity == format!("acp-login:{}", bind.source.display())
        && wefton_host_state::community_store::existing(root, &request.runtime_id)
            .is_ok_and(|store| store == bind.source)
}

/// The one rule for which folders below the data folder a launch may
/// bind read-only: the selected community login store and the prepared
/// self-unpacked payloads. Both the argv check and the mount maker call
/// this function, so the check and the maker can never drift apart.
pub fn read_only_store_bind(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    root: &Path,
    bind: &LinuxBind,
) -> bool {
    community_store_bind(request, root, bind)
        || crate::runtime_prepared::prepared_store_bind(root, bind)
}

pub(crate) fn is_bind(bind: &LinuxBind) -> bool {
    if (bind.destination == Path::new("/auth")
        || bind
            .destination
            .starts_with(wefton_transports::acp_manifest::STATE_DIR))
        && bind.source_identity == format!("acp-login:{}", bind.source.display())
    {
        return matches!(bind.access, LinuxMountAccess::ReadWrite);
    }
    (bind.source == bind.destination
        && matches!(bind.access, LinuxMountAccess::ReadWrite)
        // A manifest login dir: the tails come from the embedded
        // manifests. Person and holder logins are never bound (round
        // 4: seats carry private copies), so no login tail is matched
        // here any more; this matcher only classifies binds the
        // declaration check has already passed.
        && (wefton_transports::acp_manifest::embedded_manifests()
            .iter()
            .filter_map(wefton_transports::acp_manifest::login_relative_dir)
            .any(|rel| bind.destination.ends_with(&rel))))
        || (matches!(bind.access, LinuxMountAccess::ReadOnly)
            && AGY_TOKENS.iter().any(|name| {
                // The destination always mirrors the default folder; the
                // source is the person's token file by name, under the
                // default folder or under the `GEMINI_HOME` they set.
                bind.source.file_name().and_then(|base| base.to_str()) == Some(*name)
                    && (bind
                        .destination
                        .ends_with(Path::new(".gemini/antigravity-cli").join(name))
                        || bind
                            .destination
                            .ends_with(Path::new("logins/google.agy").join(name)))
            }))
}

/// Where a declared login appears in the guest: at the same path as
/// on the host. (Seat sign-in copies are not declared binds; they live
/// in the seat's own home by `copy_guest_paths`.)
pub(crate) enum Guest {
    /// At the same path as on the host.
    Source,
    /// Below the seat's state home, at this relative path (main's way
    /// for Grok and Copilot: the seeded copy's place).
    State(PathBuf),
}

/// One host path, below the user's home or the person's folders, that a
/// runtime may be given. Relative entries (manifest dirs) join onto the
/// home; absolute ones keep themselves under the join.
pub(crate) struct DeclaredLogin {
    pub relative: PathBuf,
    pub directory: bool,
    pub guest: Guest,
    pub access: LinuxMountAccess,
}

/// Declared host logins inside wefton's own data store for `runtime`.
/// Copy/loan vendors (`StrippedCopy`, `PrivateCopy`, `ExclusiveLoan`,
/// `StaticOrExclusiveLoan`) declare no live bind because their seats get
/// private copies from `login_holder`.
/// `google.agy` (`SharedReadOnly`) binds its token files read-only into the
/// seat's `.gemini/antigravity-cli/`.
pub(crate) fn declared_for_data(runtime: &str, data_dir: &Path) -> Vec<DeclaredLogin> {
    if crate::login_holder::uses_seat_copies(runtime) {
        return Vec::new();
    }
    match canonical_runtime_id(runtime).as_str() {
        "google.agy" => {
            let env = environment(runtime, Path::new("/"));
            let Some(guest) = env
                .get("GEMINI_HOME")
                .and_then(|home| Path::new(home).strip_prefix("/").ok())
            else {
                return Vec::new();
            };
            wefton_login_files("google.agy", data_dir)
                .into_iter()
                .filter_map(|path| {
                    let name = path.file_name()?.to_owned();
                    Some(DeclaredLogin {
                        relative: path,
                        directory: false,
                        guest: Guest::State(guest.join(name)),
                        access: LinuxMountAccess::ReadOnly,
                    })
                })
                .collect()
        }
        _ => {
            if let Some(manifest) = wefton_transports::acp_manifest::manifest_for(runtime)
                && let Some(relative) =
                    wefton_transports::acp_manifest::login_relative_dir(&manifest)
            {
                return vec![DeclaredLogin {
                    relative: relative.into(),
                    directory: true,
                    guest: Guest::Source,
                    access: LinuxMountAccess::ReadWrite,
                }];
            }
            Vec::new()
        }
    }
}

impl DeclaredLogin {
    pub(crate) fn bind(&self, home: &Path, state: &Path) -> LinuxBind {
        let source = home.join(&self.relative);
        let destination = match &self.guest {
            Guest::Source => source.clone(),
            Guest::State(relative) => state.join(relative),
        };
        LinuxBind {
            source_identity: source.to_string_lossy().into_owned(),
            destination,
            source,
            access: match self.access {
                LinuxMountAccess::ReadOnly => LinuxMountAccess::ReadOnly,
                LinuxMountAccess::ReadWrite => LinuxMountAccess::ReadWrite,
            },
        }
    }
}

/// Both the person's terminal login paths and wefton's own `<data_dir>/logins/<vendor>`
/// paths: a launch whose work folder overlaps either is refused.
pub(crate) fn login_targets(
    runtime: &str,
    home: &Path,
    vars: &PersonVars,
    data_dir: &Path,
) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = person_sign_ins(runtime, home, vars)
        .into_iter()
        .flat_map(|place| {
            std::iter::once(place.folder).chain(place.files.into_iter().map(|file| file.path))
        })
        .collect();
    if let Some(own) = wefton_login(runtime, data_dir) {
        targets.push(own.dir);
        for entry in own.files {
            targets.push(entry.path);
        }
    }
    targets
}

/// Resolve declared read-only binds from `<data_dir>/logins/<vendor>/` (agy).
/// Checks `0700`/`0600` rights and refuses symlinks.
pub(crate) fn declared_binds_for_data(
    runtime: &str,
    data_dir: &Path,
    state: &Path,
    uid: u32,
) -> Result<Vec<LinuxBind>, &'static str> {
    let mut mounts = Vec::new();
    let declared = declared_for_data(runtime, data_dir);
    if declared.is_empty() {
        return Ok(mounts);
    }
    if canonical_runtime_id(runtime) == "google.agy" {
        crate::login_holder::check_rights(data_dir, "google.agy")
            .map_err(|_| crate::login_holder::BAD_RIGHTS)?;
    }
    for login in declared {
        let path = data_dir.join(&login.relative);
        if present(&path, login.directory, uid)? {
            mounts.push(login.bind(data_dir, state));
        }
    }
    Ok(mounts)
}

/// Check that `bind` matches a declared bind from `<data_dir>/logins/<vendor>/`.
pub fn is_declared_for_data(
    bind: &LinuxBind,
    runtime: &str,
    data_dir: &Path,
    state: &Path,
) -> bool {
    declared_for_data(runtime, data_dir).iter().any(|login| {
        let expected = login.bind(data_dir, state);
        bind.source == expected.source
            && bind.destination == expected.destination
            && bind.source_identity == expected.source_identity
            && matches!(
                (&bind.access, &expected.access),
                (LinuxMountAccess::ReadOnly, LinuxMountAccess::ReadOnly)
                    | (LinuxMountAccess::ReadWrite, LinuxMountAccess::ReadWrite)
            )
    })
}

pub(crate) fn is_codex_auth_bind(bind: &LinuxBind) -> bool {
    // The destination is exact and unique to the Codex bind; the source is
    // the person's sign-in file by name, under the default folder or under
    // the `CODEX_HOME` the person set.
    matches!(bind.access, LinuxMountAccess::ReadOnly)
        && bind.destination == Path::new("/var/lib/wefton-state/auth.json")
        && bind
            .source
            .file_name()
            .is_some_and(|name| name == "auth.json")
}

/// Guest-relative paths of a copied sign-in below agent state for this
/// runtime: the seat's own copies, seeded by `login_holder`, never a
/// live bind. The red list still covers every other `auth.json` (or
/// name) under the state bind; only these copies stay readable.
pub(crate) fn copy_guest_paths(runtime: &str) -> Vec<PathBuf> {
    match canonical_runtime_id(runtime).as_str() {
        "openai.codex" => vec![PathBuf::from("auth.json")],
        "meta.muse" => vec![PathBuf::from(".config/muse/auth.json")],
        "xai.grok" => vec![PathBuf::from(".grok/auth.json")],
        "github.copilot" => vec![PathBuf::from(".copilot/config.json")],
        "google.agy" => vec![
            PathBuf::from(".gemini/antigravity-cli/antigravity-oauth-token-unified"),
            PathBuf::from(".gemini/antigravity-cli/antigravity-oauth-token-unified-session"),
        ],
        _ => Vec::new(),
    }
}

/// Guest-relative paths of sign-in files below agent state for this
/// runtime: the seat's own copies. The red list still covers every
/// other `auth.json` (or name) under the state bind; only these stay
/// readable.
pub(crate) fn declared_state_sign_in_guest_paths(runtime: &str) -> Vec<PathBuf> {
    copy_guest_paths(runtime)
}

pub(crate) fn sessions(bind: &LinuxBind) -> Option<PathBuf> {
    (is_bind(bind) && bind.destination.ends_with(".grok"))
        .then(|| bind.destination.join("sessions"))
}

pub(crate) fn environment(runtime: &str, home: &Path) -> BTreeMap<String, String> {
    // Single shared helper: the per-runtime login locations live in
    // `wefton_transports::account_login`. The retained
    // bubblewrap container and the one-shot/native transports resolve the
    // selected account login through the same table. Unknown runtimes keep
    // the historical empty overlay.
    let runtime = canonical_runtime_id(runtime);
    if !RUNTIMES.contains(&runtime.as_str()) {
        return BTreeMap::new();
    }
    let mut env = wefton_transports::account_login::account_login_env(&runtime, home);
    if runtime.as_str() == "google.agy" {
        env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "1".into());
    }
    env
}

/// `environment`, with the person's folder names: the guest names the
/// same host folders the binds carry, from the one sign-in function.
pub(crate) fn environment_with_xdg(
    runtime: &str,
    home: &Path,
    vars: &PersonVars,
) -> BTreeMap<String, String> {
    // No per-runtime override: the seat's program reads its own
    // home, where its private sign-in copies lie (the loginrenew).
    // wefton's own Muse folder is never named here: no seat may even
    // resolve the holder's path.
    let _ = vars;
    environment(runtime, home)
}
