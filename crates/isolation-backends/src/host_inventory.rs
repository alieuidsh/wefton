use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const REGISTRY: &str = include_str!("../../../assets/runtimes/registry.json");

fn refuse(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "host mask inventory unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn safe(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        && path.to_str().is_some_and(|value| {
            !value.starts_with("//")
                && !value
                    .split('/')
                    .any(|segment| segment == "." || segment == "..")
                && !value.contains(['\\', ':', ',', '\0', '\n', '\r'])
        })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInventory {
    pub user_homes: Vec<String>,
    pub login_dirs: Vec<String>,
    /// Fingerprint of the account source this snapshot was read from.
    pub account_fingerprint: String,
    /// Fingerprint of the runtime registry this snapshot resolves against.
    pub registry_revision: String,
}
impl HostInventory {
    /// Vendor login folders of every user on the host, each the whole
    /// folder a runtime may mount one file from. Masks, not visible paths:
    /// any host view hides them, so a turn never sees another login through
    /// `/host`. A home opening that would put one back is refused.
    #[allow(missing_docs)]
    pub fn bwrap_login_masks(&self) -> Vec<crate::linux_exec::HostMask> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.bwrap_login_masks_for(
            home.as_deref().unwrap_or(Path::new("/nonexistent")),
            &wefton_host_state::core_locations::person_vars_from_process(),
        )
    }

    /// [`bwrap_login_masks`](Self::bwrap_login_masks) for an explicit person:
    /// the current home resolves with the person's own variables (so a
    /// sign-in under a custom folder, even outside the home, stays
    /// covered); every other home resolves its defaults only, since its
    /// variables are not visible here.
    pub fn bwrap_login_masks_for(
        &self,
        current_home: &Path,
        current: &wefton_execution_ports::person_login::PersonVars,
    ) -> Vec<crate::linux_exec::HostMask> {
        use crate::bwrap_launch::login;
        let none = wefton_execution_ports::person_login::PersonVars::none();
        self.user_homes
            .iter()
            .flat_map(|home| {
                let home = Path::new(home);
                let vars = if home == current_home { current } else { &none };
                login::RUNTIMES
                    .iter()
                    .copied()
                    .chain(std::iter::once("cursor.cursor"))
                    .flat_map(move |runtime| {
                        login::mask_paths_for(runtime, home, vars)
                            .into_iter()
                            .map(|path| crate::linux_exec::HostMask {
                                path,
                                directory: true,
                                from: None,
                            })
                    })
            })
            .collect()
    }
}
/// Resolve the Linux catalogue against actual paths at launch time.
/// The first approved root is the active workspace. Other roots are scanned
/// without exempting them from the masks for other spaces.
pub fn catalogue_masks(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
) -> Result<Vec<crate::linux_exec::HostMask>, WeftonError> {
    crate::host_red_list::masks(homes, data_dir, other_roots)
}

/// `catalogue_masks`, with `granted` paths (the review scratch directory a
/// launch binds into the guest) kept out of every mask like the workspace.
pub fn catalogue_masks_granted(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
    granted: &[String],
) -> Result<Vec<crate::linux_exec::HostMask>, WeftonError> {
    crate::host_red_list::masks_granted(homes, data_dir, other_roots, granted)
}

/// The red-list covers at and below `source`, a folder the host brings
/// into a sandbox: what a tool server's export of the commit must cover.
/// The same rules as a launch, matched against this folder itself.
pub fn covers_below(
    homes: &[String],
    data_dir: &Path,
    source: &Path,
) -> Result<Vec<crate::linux_exec::HostMask>, WeftonError> {
    crate::host_red_list::masks_below(homes, Some(data_dir), source)
}

/// The host view of a launch: every home folder is empty, the project and
/// what was opened are put back read-only under `/host`, and the red list
/// applies to what the sandbox can reach, and a note that says how more is
/// opened. Home tools are not put back here; they mount at one guest place
/// of wefton instead (see `home_view::plan`).
pub fn view_without_homes(
    homes: &[String],
    data_dir: &Path,
    project_roots: &[String],
    granted: &[String],
    opened: &[PathBuf],
    mut masks: Vec<crate::linux_exec::HostMask>,
) -> Result<Vec<crate::linux_exec::HostMask>, WeftonError> {
    use crate::home_view;
    use crate::linux_exec::HostMask;
    let hidden = home_view::hidden_homes(homes);
    // One judging pass for the whole view: every entry stands judged, with
    // the covers from the search that let it in. Refused roots are told
    // through the launch record, not here.
    let (entries, _) = home_view::view_of(&hidden, project_roots, opened, data_dir);
    let shown: Vec<PathBuf> = entries
        .iter()
        .map(|entry| entry.path().to_path_buf())
        .collect();
    masks.extend(entries.iter().flat_map(|entry| {
        entry.covers().iter().map(|(path, directory)| HostMask {
            path: path.clone(),
            directory: *directory,
            from: None,
        })
    }));
    for mask in
        crate::host_red_list::masks_in_view(homes, data_dir, project_roots, granted, &shown)?
    {
        if let Some(existing) = masks.iter_mut().find(|existing| existing.path == mask.path) {
            *existing = mask;
        } else {
            masks.push(mask);
        }
    }
    let drives = crate::wsl::host_windows_drives();
    // A mask wins over a put-back path at or above it. On a Windows drive any
    // letter case reaches around a cover, so a folder that needs one stays out.
    let denied = |path: &Path| {
        let on_drive = crate::wsl::resolved_drive_path(path, &drives).is_some();
        masks.iter().any(|mask| {
            mask.path == path
                || (mask.directory && path.starts_with(&mask.path))
                || (on_drive && mask.path.exists() && mask.path.starts_with(path))
        })
    };
    let shown: Vec<PathBuf> = shown.into_iter().filter(|path| !denied(path)).collect();
    if let Some(note) = home_view::write_note(data_dir) {
        masks.push(HostMask {
            path: Path::new("/").join(home_view::NOTE_NAME),
            directory: false,
            from: Some(note),
        });
    }
    for path in shown {
        masks.push(HostMask {
            directory: path.is_dir(),
            from: Some(path.clone()),
            path,
        });
    }
    Ok(masks)
}

pub struct HostInventoryOwner {
    account_file: PathBuf,
}
impl HostInventoryOwner {
    pub fn system() -> Self {
        Self {
            account_file: "/etc/passwd".into(),
        }
    }
    pub fn snapshot(&self) -> Result<HostInventory, WeftonError> {
        let bytes =
            std::fs::read(&self.account_file).map_err(|_| refuse("account_source_unreadable"))?;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        build(&bytes, REGISTRY, home.as_deref())
    }
    pub fn revalidate(&self, previous: &HostInventory) -> Result<(), WeftonError> {
        if self.snapshot()? != *previous {
            return Err(refuse("host_inventory_changed"));
        }
        Ok(())
    }
}
fn build(
    accounts: &[u8],
    registry: &str,
    current_home: Option<&Path>,
) -> Result<HostInventory, WeftonError> {
    let text = std::str::from_utf8(accounts).map_err(|_| refuse("account_source_invalid"))?;
    if text.is_empty() || !text.ends_with('\n') {
        return Err(refuse("account_source_partial"));
    }
    let mut homes = BTreeSet::new();
    let mut root = false;
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split(':').collect();
        if fields.len() != 7
            || fields[0].is_empty()
            || !names.insert(fields[0])
            || fields[2].parse::<u32>().is_err()
            || fields[3].parse::<u32>().is_err()
        {
            return Err(refuse("account_source_invalid"));
        }
        let path = Path::new(fields[5]);
        if !safe(path) {
            return Err(refuse("account_home_invalid"));
        }
        root |= fields[2] == "0";
        homes.insert(fields[5].to_owned());
    }
    if !root || homes.is_empty() {
        return Err(refuse("account_source_partial"));
    }
    if let Some(path) = current_home {
        if !safe(path) {
            return Err(refuse("current_home_invalid"));
        }
        homes.insert(
            path.to_str()
                .ok_or_else(|| refuse("current_home_invalid"))?
                .to_owned(),
        );
    }
    let value: serde_json::Value =
        serde_json::from_str(registry).map_err(|_| refuse("runtime_registry_invalid"))?;
    let runtimes = value
        .get("runtimes")
        .and_then(serde_json::Value::as_array)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| refuse("runtime_registry_invalid"))?;
    let mut names =
        BTreeSet::from(wefton_contracts::acp_manifest_facts::HOME_MASK_DIRS.map(str::to_owned));
    let mut runtime_ids = BTreeSet::new();
    for runtime in runtimes {
        let id = runtime
            .get("metadata")
            .and_then(|v| v.get("id"))
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| refuse("runtime_registry_invalid"))?;
        if !runtime_ids.insert(id) {
            return Err(refuse("runtime_registry_invalid"));
        }
        let sandbox = runtime
            .get("spec")
            .and_then(|v| v.get("sandbox"))
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| refuse("runtime_registry_invalid"))?;
        if let Some(login) = sandbox.get("login_dir") {
            let mount = login
                .get("mount")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| refuse("runtime_registry_invalid"))?;
            let path = Path::new(mount);
            if !safe(path) || path == Path::new("/") {
                return Err(refuse("runtime_login_invalid"));
            }
            names.insert(mount.trim_start_matches('/').to_owned());
        }
    }
    let mut dirs = BTreeSet::new();
    for home in &homes {
        for name in &names {
            dirs.insert(format!("{}/{name}", home.trim_end_matches('/')));
        }
    }
    Ok(HostInventory {
        user_homes: homes.into_iter().collect(),
        login_dirs: dirs.into_iter().collect(),
        account_fingerprint: fingerprint(accounts),
        registry_revision: fingerprint(registry.as_bytes()),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    const ACCOUNTS: &[u8] = b"root:x:0:0:root:/root:/bin/sh\na:x:1000:1000:A:/home/a:/bin/sh\n";
    #[test]
    fn complete_inventory_has_all_sources_and_stable_evidence() {
        let v = build(ACCOUNTS, REGISTRY, Some(Path::new("/extra"))).unwrap();
        for home in ["/root", "/home/a", "/extra"] {
            for name in ["logins", ".codex", ".ssh", "auth", "credentials"] {
                assert!(v.login_dirs.contains(&format!("{home}/{name}")));
            }
        }
        assert_eq!(v.account_fingerprint.len(), 64);
        assert_eq!(v.registry_revision.len(), 64);
        assert_ne!(
            v.account_fingerprint,
            build(b"root:x:0:0:root:/root:/bin/sh\n", REGISTRY, None)
                .unwrap()
                .account_fingerprint
        );
    }
    #[test]
    fn account_owner_detects_changes_and_unreadable_source() {
        let path = std::env::temp_dir().join(format!("wefton-inventory-{}", std::process::id()));
        std::fs::write(&path, ACCOUNTS).unwrap();
        let owner = HostInventoryOwner {
            account_file: path.clone(),
        };
        let snapshot = owner.snapshot().unwrap();
        owner.revalidate(&snapshot).unwrap();
        std::fs::write(&path, b"root:x:0:0:root:/root:/bin/sh\n").unwrap();
        assert!(owner.revalidate(&snapshot).is_err());
        std::fs::remove_file(path).unwrap();
        assert!(owner.snapshot().is_err());
    }
    #[test]
    fn root_directory_is_a_valid_account_home() {
        let inventory = build(b"root:x:0:0:root:/:/bin/sh\n", REGISTRY, None).unwrap();
        assert!(inventory.user_homes.contains(&"/".into()));
        assert!(inventory.login_dirs.contains(&"/.codex".into()));
        assert!(inventory.login_dirs.contains(&"/credentials".into()));
    }
    #[test]
    fn partial_accounts_or_registry_refuse() {
        for input in [
            b"".as_slice(),
            b"root:x:0:0:root:/root:/bin/sh".as_slice(),
            b"a:x:1:1::/home/a:/bin/sh\n".as_slice(),
            b"root:x:0:0::../root:/bin/sh\n".as_slice(),
        ] {
            assert!(build(input, REGISTRY, None).is_err());
        }
        assert!(build(ACCOUNTS, "{}", None).is_err());
        assert!(build(ACCOUNTS, REGISTRY, Some(Path::new("relative"))).is_err());
    }
}
