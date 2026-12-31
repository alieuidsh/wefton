use std::path::{Path, PathBuf};

use wefton_execution_ports::transport::LaunchScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::StatePorts;

use crate::fs_boundary::{BoundaryLease, HostBoundary};

use super::{boundary_error, runtime_leaf, stage_error, valid_segment};

/// Windows re-pins the checked staging subtree for each operation. Keeping
/// even a descendant open across a turn would block moves of user directories.
pub(super) struct PreparedStagingDir {
    leaf_relative: PathBuf,
    leaf_path: PathBuf,
    #[cfg(windows)]
    lineage: crate::fs_boundary::win::StagingLineage,
    #[cfg(not(windows))]
    held: HeldStagingDir,
}

#[cfg(not(windows))]
struct HeldStagingDir {
    boundary: HostBoundary,
    _held_entries: Vec<Box<dyn OwnedEntry>>,
    leaf_lease: BoundaryLease,
    marker_lease: Option<BoundaryLease>,
}

impl PreparedStagingDir {
    fn from_leases(
        boundary: HostBoundary,
        leaf_relative: PathBuf,
        leaf_path: PathBuf,
        entries: Vec<Box<dyn OwnedEntry>>,
        leaf_lease: BoundaryLease,
        marker_lease: Option<BoundaryLease>,
    ) -> Result<Self, WeftonError> {
        #[cfg(windows)]
        {
            let lineage = crate::fs_boundary::win::StagingLineage::capture(
                &leaf_lease,
                marker_lease.as_ref(),
            )?;
            drop((boundary, entries, leaf_relative));
            Ok(Self {
                leaf_path,
                leaf_relative: PathBuf::new(),
                lineage,
            })
        }
        #[cfg(not(windows))]
        Ok(Self {
            leaf_relative,
            leaf_path,
            held: HeldStagingDir {
                boundary,
                _held_entries: entries,
                leaf_lease,
                marker_lease,
            },
        })
    }

    pub(super) fn boundary(&self) -> Result<HostBoundary, WeftonError> {
        #[cfg(windows)]
        return self.lineage.open().map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "L1 staging directory boundary changed",
                "L1 暫存目錄邊界已變更",
            )
        });
        #[cfg(not(windows))]
        Ok(self.held.boundary.clone())
    }

    pub(super) fn leaf_path(&self) -> &Path {
        &self.leaf_path
    }

    pub(super) fn target_relative(&self, file_name: &str) -> PathBuf {
        self.leaf_relative.join(file_name)
    }

    pub(super) fn check(&self) -> Result<(), WeftonError> {
        self.boundary()?.validate_for_launch()?;
        #[cfg(not(windows))]
        {
            self.held.leaf_lease.check()?;
            if let Some(marker) = &self.held.marker_lease {
                marker.check()?;
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn leaf_dir_fd(&self) -> Option<&std::fs::File> {
        self.held
            .leaf_lease
            ._handles
            .last()
            .map(|handle| handle.as_ref())
    }

    pub(super) fn for_existing_dir(dir: &Path) -> Result<Self, WeftonError> {
        let dir_meta = std::fs::symlink_metadata(dir).map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "l1_staging_dir_unavailable",
                "L1 staging directory is unavailable",
                "L1 暫存目錄無法使用",
            )
        })?;
        if crate::fs_boundary::is_link(&dir_meta) || !dir_meta.is_dir() {
            let mut error = stage_error(
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "L1 staging target must be a real directory",
                "L1 暫存目標必須是實體目錄",
            );
            let check = if crate::fs_boundary::is_link(&dir_meta) {
                "reparse"
            } else {
                "identity"
            };
            error
                .details
                .insert("check".into(), JsonValue::String(check.into()));
            return Err(error);
        }
        let canonical = std::fs::canonicalize(dir).map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "l1_staging_dir_unavailable",
                "L1 staging directory is unavailable",
                "L1 暫存目錄無法使用",
            )
        })?;
        let root_pin = crate::fs_identity::checked_path(&canonical, false).map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "L1 staging target must be a real directory",
                "L1 暫存目標必須是實體目錄",
            )
        })?;
        let root_identity = root_pin.identity().ok_or_else(|| {
            stage_error(
                ErrorCode::Forbidden,
                "l1_staging_dir_unavailable",
                "L1 staging directory is unavailable",
                "L1 暫存目錄無法使用",
            )
        })?;
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: canonical,
            authorized_identity: root_identity,
        })
        .map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "cannot pin L1 staging directory boundary",
                "無法釘選 L1 暫存目錄邊界",
            )
        })?;
        let leaf_lease = boundary
            .make_lease(
                Path::new(""),
                &LeaseOptions {
                    allow_missing: false,
                    directory: true,
                },
            )
            .map_err(|err| {
                boundary_error(
                    &err,
                    ErrorCode::Forbidden,
                    "l1_staging_dir_invalid",
                    "cannot lease L1 staging directory",
                    "無法取得 L1 暫存目錄租約",
                )
            })?;
        let prepared = Self::from_leases(
            boundary,
            PathBuf::new(),
            dir.to_path_buf(),
            Vec::new(),
            leaf_lease,
            None,
        )?;
        prepared.check().map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "l1_staging_dir_invalid",
                "L1 staging directory boundary changed during preparation",
                "準備期間 L1 暫存目錄邊界已變更",
            )
        })?;
        Ok(prepared)
    }
}

/// Shared membership and bound-root verification used by both Linux and non-Linux L1 staging.
pub(super) fn verify_agent_membership_and_root(
    state: &dyn StatePorts,
    data_root: &Path,
    scope: &LaunchScope,
    runtime_id: &str,
) -> Result<(PathBuf, &'static str), WeftonError> {
    let leaf = runtime_leaf(runtime_id).ok_or_else(|| {
        stage_error(
            ErrorCode::Unsupported,
            "l1_instruction_file_unsupported",
            &format!("native L1 instruction file staging is not verified for `{runtime_id}`"),
            &format!("`{runtime_id}` 尚未驗證原生 L1 指令檔投遞"),
        )
    })?;
    if !valid_segment(&scope.agent_id)
        || scope.project_id.is_empty()
        || scope.project_id.len() > 512
        || scope.session_id.is_empty()
    {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_scope_invalid",
            "agent scope is invalid for L1 staging",
            "L1 暫存的代理程式範圍無效",
        ));
    }
    let canonical_root = std::fs::canonicalize(data_root).map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "l1_staging_dir_unavailable",
            "data directory is unavailable for L1 staging",
            "L1 暫存的資料目錄無法使用",
        )
    })?;
    if state.filesystem().bound_data_root()? != canonical_root {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_root_mismatch",
            "data directory does not match the bound host root",
            "資料目錄與主機繫結根目錄不相符",
        ));
    }
    let row = state
        .project_store(&scope.project_id)?
        .get("agents", &scope.agent_id)?
        .ok_or_else(|| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_not_found",
                "agent record not found in project for L1 staging",
                "專案中找不到 L1 暫存目標代理程式紀錄",
            )
        })?;
    let same_project =
        matches!(row.fields.get("projectId"), Some(JsonValue::String(v)) if v == &scope.project_id);
    let same_runtime = matches!(
        row.fields.get("runtimePluginId"),
        Some(JsonValue::String(v)) if v == runtime_id
    );
    if row.id != scope.agent_id || !same_project || !same_runtime {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_scope_mismatch",
            "agent membership does not match project or runtime for L1 staging",
            "代理程式所屬專案或執行環境與 L1 暫存範圍不相符",
        ));
    }
    Ok((canonical_root, leaf))
}

fn ensure_private_dir_in_boundary(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<(Box<dyn OwnedEntry>, bool), WeftonError> {
    match crate::fs_boundary_owned::create_private_directory(boundary, relative) {
        Ok(entry) => Ok((entry, true)),
        Err(err) if err.code == ErrorCode::Conflict => {
            let existing = boundary.stat(relative).map_err(|_| {
                stage_error(
                    ErrorCode::Forbidden,
                    "agent_directory_unavailable",
                    "agent staging path component must be a real directory",
                    "代理程式暫存路徑元件必須是實體目錄",
                )
            })?;
            let Some(id) = existing.filter(|entry| entry.kind == EntryKind::Directory) else {
                return Err(stage_error(
                    ErrorCode::Forbidden,
                    "agent_directory_unavailable",
                    "agent staging path component must be a real directory",
                    "代理程式暫存路徑元件必須是實體目錄",
                ));
            };
            crate::fs_boundary_owned::restrict_directory_to_owner(boundary, relative).map_err(
                |err| {
                    boundary_error(
                        &err,
                        ErrorCode::Forbidden,
                        "agent_directory_not_private",
                        "agent staging directory must be owned by the current user and private",
                        "代理程式暫存目錄必須屬於目前使用者且為私有權限",
                    )
                },
            )?;
            let entry =
                crate::fs_boundary_owned::acquire_owned(boundary, relative, &id, "l1_staging")
                    .map_err(|err| {
                        boundary_error(
                            &err,
                            ErrorCode::Forbidden,
                            "agent_directory_unavailable",
                            "cannot pin existing private agent staging directory",
                            "無法釘選既有的代理程式私有暫存目錄",
                        )
                    })?;
            Ok((entry, false))
        }
        Err(err) => Err(boundary_error(
            &err,
            ErrorCode::Forbidden,
            "agent_directory_unavailable",
            "cannot create private agent staging directory",
            "無法建立代理程式私有暫存目錄",
        )),
    }
}

fn ensure_project_marker_in_boundary(
    boundary: &HostBoundary,
    agent_rel: &Path,
    project_id: &str,
    created: bool,
) -> Result<(BoundaryLease, Option<Box<dyn OwnedEntry>>), WeftonError> {
    let marker_rel = agent_rel.join(".project");
    let created_entry = if created {
        let mut entry = boundary
            .create_file(&marker_rel, project_id.as_bytes(), 0o600)
            .map_err(|_| {
                stage_error(
                    ErrorCode::Forbidden,
                    "agent_owner_unconfirmed",
                    "cannot create project ownership marker for L1 staging",
                    "無法建立 L1 暫存專案歸屬標記",
                )
            })?;
        entry.sync().map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "cannot sync project ownership marker for L1 staging",
                "無法同步 L1 暫存專案歸屬標記",
            )
        })?;
        Some(entry)
    } else {
        None
    };
    let marker_lease = boundary
        .make_lease(
            &marker_rel,
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "missing project ownership marker in agent staging directory",
                "代理程式暫存目錄缺少專案歸屬標記",
            )
        })?;
    let Some(marker_id) = marker_lease
        .identity()
        .filter(|entry| entry.kind == EntryKind::File)
    else {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_owner_unconfirmed",
            "project ownership marker must be a regular non-symlink file",
            "專案歸屬標記必須是一般非符號連結檔案",
        ));
    };
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, fstat, openat};
        let parent_fd = marker_lease._handles.last().ok_or_else(|| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "project ownership marker parent handle unavailable",
                "無法取得專案歸屬標記的父目錄控制代碼",
            )
        })?;
        let fd = openat(
            parent_fd.as_ref(),
            ".project",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "cannot inspect project ownership marker",
                "無法檢查專案歸屬標記",
            )
        })?;
        let stat = fstat(&fd).map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "cannot inspect project ownership marker",
                "無法檢查專案歸屬標記",
            )
        })?;
        if stat.st_uid != rustix::process::geteuid().as_raw()
            || (stat.st_mode & libc::S_IFMT) != libc::S_IFREG
            || (stat.st_mode & 0o7777) != 0o600
            || stat.st_nlink != 1
            || stat.st_dev != marker_id.device
            || stat.st_ino != marker_id.inode
        {
            return Err(stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "project ownership marker must be a private regular file",
                "專案歸屬標記必須是一般私有檔案",
            ));
        }
    }
    #[cfg(windows)]
    {
        let file = crate::fs_identity::open_no_follow(&marker_lease.path).map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "cannot inspect project ownership marker",
                "無法檢查專案歸屬標記",
            )
        })?;
        let (actual, links) = crate::fs_identity::identity_of(&file).map_err(|_| {
            stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "cannot inspect project ownership marker",
                "無法檢查專案歸屬標記",
            )
        })?;
        if links != 1 || !crate::fs_identity::same_entry(&marker_id, &actual) {
            return Err(stage_error(
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "project ownership marker must be a private regular file",
                "專案歸屬標記必須是一般私有檔案",
            ));
        }
        crate::fs_login_windows::verify_owner_only(&file).map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "agent_owner_unconfirmed",
                "project ownership marker must be a private regular file",
                "專案歸屬標記必須是一般私有檔案",
            )
        })?;
    }
    let contents = boundary.read_bounded(&marker_rel, 513).map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "agent_owner_unconfirmed",
            "cannot read project ownership marker",
            "無法讀取專案歸屬標記",
        )
    })?;
    if contents != project_id.as_bytes() {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_owner_mismatch",
            "agent staging directory belongs to a different project",
            "代理程式暫存目錄屬於其他專案",
        ));
    }
    marker_lease.check().map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "agent_owner_unconfirmed",
            "project ownership marker changed during verification",
            "專案歸屬標記於驗證期間變更",
        )
    })?;
    Ok((marker_lease, created_entry))
}

/// Cross-platform private-directory preparation backed by `HostBoundary` and `fs_boundary_owned`.
/// Validate all leases before handing the directory to staging.
pub(super) fn prepare_portable_agent_dir(
    state: &dyn StatePorts,
    data_root: &Path,
    scope: &LaunchScope,
    runtime_id: &str,
) -> Result<PreparedStagingDir, WeftonError> {
    let (canonical_root, leaf) =
        verify_agent_membership_and_root(state, data_root, scope, runtime_id)?;
    let root_pin = crate::fs_identity::checked_path(&canonical_root, false)?;
    let root_identity = root_pin.identity().ok_or_else(|| {
        stage_error(
            ErrorCode::Forbidden,
            "l1_staging_dir_unavailable",
            "data directory is unavailable for L1 staging",
            "L1 暫存的資料目錄無法使用",
        )
    })?;
    root_pin.check()?;
    let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
        registered_source: canonical_root.clone(),
        authorized_identity: root_identity,
    })
    .map_err(|_| {
        stage_error(
            ErrorCode::Forbidden,
            "agent_directory_unavailable",
            "cannot pin data root boundary for L1 staging",
            "無法釘選 L1 暫存的資料根目錄邊界",
        )
    })?;

    let base_rel = PathBuf::from("agent-state");
    let (base_entry, _) = ensure_private_dir_in_boundary(&boundary, &base_rel)?;
    let agent_rel = base_rel.join(&scope.agent_id);
    let (agent_entry, agent_created) = ensure_private_dir_in_boundary(&boundary, &agent_rel)?;
    let (marker_lease, marker_entry) =
        ensure_project_marker_in_boundary(&boundary, &agent_rel, &scope.project_id, agent_created)?;
    let leaf_rel = agent_rel.join(leaf);
    let (leaf_entry, _) = ensure_private_dir_in_boundary(&boundary, &leaf_rel)?;
    let leaf_lease = boundary
        .make_lease(
            &leaf_rel,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )
        .map_err(|err| {
            boundary_error(
                &err,
                ErrorCode::Forbidden,
                "agent_directory_unavailable",
                "cannot lease agent staging directory",
                "無法取得代理程式暫存目錄租約",
            )
        })?;
    if !matches!(
        leaf_lease.identity(),
        Some(ref id) if crate::fs_identity::same_entry(id, &leaf_entry.identity())
    ) {
        return Err(stage_error(
            ErrorCode::Forbidden,
            "agent_directory_unavailable",
            "agent staging directory changed during preparation",
            "代理程式暫存目錄於準備期間變更",
        ));
    }
    let mut held_entries = vec![base_entry, agent_entry, leaf_entry];
    if let Some(entry) = marker_entry {
        held_entries.push(entry);
    }
    let leaf_path = crate::fs_boundary::strip_verbatim(canonical_root).join(&leaf_rel);
    let prepared = PreparedStagingDir::from_leases(
        boundary,
        leaf_rel,
        leaf_path,
        held_entries,
        leaf_lease,
        Some(marker_lease),
    )?;
    prepared.check().map_err(|err| {
        boundary_error(
            &err,
            ErrorCode::Forbidden,
            "agent_directory_unavailable",
            "agent staging directory boundary changed during preparation",
            "代理程式暫存目錄邊界於準備期間變更",
        )
    })?;
    root_pin.check()?;
    Ok(prepared)
}
