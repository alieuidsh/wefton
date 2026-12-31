//! Per-launch grants and launch convergence.
use super::*;

/// What one launch hands to the agent on a folder or file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantAccess {
    /// Read, list and execute, inherited by everything below.
    Read,
    /// Full control and the low label, inherited: the agent writes here.
    Write,
    /// Read and execute on this one file (a runtime image).
    Execute,
}

/// One folder or file a launch hands to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchGrant {
    pub path: PathBuf,
    pub access: GrantAccess,
}

/// What `converge_launch` found and wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConvergence {
    pub identities: LaunchIdentities,
    pub agent_sid: String,
    pub environment_sid: String,
    /// Ledger rows written by this call (0 once the agent's entries are in place).
    pub rows_written: usize,
}

pub(super) fn drive_text(path: &Path) -> Result<String, WeftonError> {
    let text = path.to_string_lossy();
    let text = text.strip_prefix("\\\\?\\").unwrap_or(&text);
    let text = text.trim_end_matches('\\').to_string();
    let b = text.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return Err(failure(
            ErrorCode::InvalidInput,
            "launch_path_invalid",
            &path.to_string_lossy(),
        ));
    }
    Ok(text)
}

fn file_row(
    path: &str,
    kind: AclRowKind,
    rid: Option<u32>,
    mask: u32,
    inherit: u8,
    owner: &RowOwner,
) -> AclRow {
    AclRow {
        target: AclTarget::File(path.to_string()),
        kind,
        rid,
        mask,
        inherit,
        owner: owner.clone(),
    }
}

/// The folders strictly between `top` and `path`, outermost first (`top` itself excluded).
fn between(top: &str, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = Path::new(path).parent();
    while let Some(dir) = current {
        let text = dir.to_string_lossy().trim_end_matches('\\').to_string();
        if text.len() <= top.len() || !within(&text, top) {
            break;
        }
        out.push(text);
        current = dir.parent();
    }
    out.reverse();
    out
}

/// Every ancestor of `path` from the volume root, outermost first.
fn ancestors_from_volume(path: &str) -> Vec<String> {
    let mut out: Vec<String> = Path::new(path)
        .ancestors()
        .skip(1)
        .map(|dir| {
            let text = dir.to_string_lossy().to_string();
            if text.len() == 2 {
                format!("{text}\\")
            } else {
                text
            }
        })
        .collect();
    out.reverse();
    out
}

/// Brings the access entries one launch needs in place: the agent's space (its own folder with
/// the low label), the grant on every launch folder below the data folder, list-only for every
/// agent on each folder above a launch folder that the agent token cannot list, and
/// read+execute on each runtime image the agent token cannot run. Every entry is a ledger row,
/// so a later launch of the same agent with the same folders writes nothing. A launch folder
/// outside the data folder gets no inherited entry (wefton never re-applies inheritance there);
/// it must already be reachable under the agent token, else the launch is refused naming it.
/// `managed` lists dedicated folders outside the data folder that wefton manages as a whole.
pub fn converge_launch(
    data: &Path,
    agent: &str,
    grants: &[LaunchGrant],
    managed: &[PathBuf],
    progress: &mut dyn AclProgress,
) -> Result<LaunchConvergence, WeftonError> {
    use crate::win_agent_token::AgentTokenProbe;
    use crate::win_launch_env::{Access, AccessProbe};
    let mut paths = Paths::new(data)?;
    if !valid_folder_id(agent) {
        return Err(failure(ErrorCode::InvalidInput, "acl_plan_refused", agent));
    }
    for folder in managed {
        paths.managed.push(drive_text(folder)?);
    }
    let _lock = lock(&paths.control)?;
    let mut record = read_record(&paths.control)?.ok_or_else(|| {
        failure(
            ErrorCode::Conflict,
            "sandbox_setup_required",
            &paths.data_text,
        )
    })?;
    let mut ledger = Ledger::open(&paths.control, &record.prefix)?;
    ledger.drop_torn_tail()?;
    let known = record.agents.contains_key(agent);
    let rid = record.agent_rid(agent)?;
    if !known {
        write_record(&paths.control, &record)?;
    }
    let agent_sid = record.prefix.sid_text(rid);
    let environment_sid = record.prefix.sid_text(ENVIRONMENT_RID);
    let probe = AgentTokenProbe::for_agent(&agent_sid, &environment_sid, None)?;
    let owner = RowOwner::Agent(agent.to_string());
    let space = space_dir(&paths.data_text, agent);
    ensure_dir(Path::new(&spaces_dir(&paths.data_text)))?;
    ensure_dir(Path::new(&space))?;
    let mut rows = vec![
        file_row(
            &space,
            AclRowKind::Allow,
            Some(rid),
            MASK_FULL,
            INHERIT_DIR,
            &owner,
        ),
        file_row(
            &space,
            AclRowKind::Label,
            None,
            LABEL_NO_WRITE_UP,
            INHERIT_DIR,
            &owner,
        ),
    ];
    let mut listed = std::collections::BTreeSet::new();
    let mut list_only = |dir: &str, mask: u32, rows: &mut Vec<AclRow>| -> Result<(), WeftonError> {
        if !listed.insert(dir.to_ascii_lowercase()) {
            return Ok(());
        }
        if !probe.check(Path::new(dir), Access::ReadAttributes)?.allowed {
            rows.push(file_row(
                dir,
                AclRowKind::Allow,
                Some(ENVIRONMENT_RID),
                mask,
                INHERIT_NONE,
                &RowOwner::Install,
            ));
        }
        Ok(())
    };
    for grant in grants {
        let path = drive_text(&grant.path)?;
        let inside = within(&path, &paths.data_text) && path.len() > paths.data_text.len();
        let dedicated = paths.managed.iter().any(|root| within(&path, root));
        if within(&path, &control_dir(&paths.data_text)) {
            return Err(failure(
                ErrorCode::Forbidden,
                "acl_plan_control_touched",
                &path,
            ));
        }
        let (above, mask) = if inside {
            (between(&paths.data_text, &path), MASK_LIST_ONLY)
        } else {
            (ancestors_from_volume(&path), MASK_TRAVERSE_ONLY)
        };
        for dir in above {
            list_only(&dir, mask, &mut rows)?;
        }
        match grant.access {
            GrantAccess::Execute => {
                if !probe.check(Path::new(&path), Access::ReadExecute)?.allowed {
                    rows.push(file_row(
                        &path,
                        AclRowKind::Allow,
                        Some(rid),
                        MASK_READ_EXECUTE,
                        INHERIT_NONE,
                        &owner,
                    ));
                }
            }
            GrantAccess::Read if inside || dedicated => {
                rows.push(file_row(
                    &path,
                    AclRowKind::Allow,
                    Some(rid),
                    MASK_READ_EXECUTE,
                    INHERIT_DIR,
                    &owner,
                ));
            }
            GrantAccess::Write if inside || dedicated => {
                rows.push(file_row(
                    &path,
                    AclRowKind::Allow,
                    Some(rid),
                    MASK_FULL,
                    INHERIT_DIR,
                    &owner,
                ));
                rows.push(file_row(
                    &path,
                    AclRowKind::Label,
                    None,
                    LABEL_NO_WRITE_UP,
                    INHERIT_DIR,
                    &owner,
                ));
            }
            GrantAccess::Read | GrantAccess::Write => {
                let access = if grant.access == GrantAccess::Read {
                    Access::ReadExecute
                } else {
                    Access::Write
                };
                if !probe.check(Path::new(&path), access)?.allowed {
                    return Err(failure(
                        ErrorCode::Forbidden,
                        "launch_folder_unreachable",
                        &path,
                    ));
                }
            }
        }
    }
    let mut written = 0;
    for row in &rows {
        replace_other_grant(&paths, &mut ledger, row)?;
        if apply_row(&paths, &mut ledger, row, progress)? {
            written += 1;
        }
    }
    Ok(LaunchConvergence {
        identities: LaunchIdentities {
            agent: record.prefix.sid_bytes(rid),
            environment: record.prefix.sid_bytes(ENVIRONMENT_RID),
            login: None,
            space: PathBuf::from(space),
        },
        agent_sid,
        environment_sid,
        rows_written: written,
    })
}

/// A launch that hands a folder over with other access than an earlier one (read, then write):
/// the earlier entry of the same SID on the same object is removed first, so the object never
/// carries two entries of one SID.
fn replace_other_grant(
    paths: &Paths,
    ledger: &mut Ledger,
    row: &AclRow,
) -> Result<(), WeftonError> {
    if row.kind != AclRowKind::Allow || ledger.view.live_match(row).is_some() {
        return Ok(());
    }
    let Some(rid) = row.rid else {
        return Ok(());
    };
    let sid = ledger.view.prefix.sid_text(rid);
    let stale: Vec<usize> = (0..ledger.view.rows.len())
        .filter(|i| {
            let (other, state) = &ledger.view.rows[*i];
            *state != RowState::Removed
                && other.kind == AclRowKind::Allow
                && other.sid.as_deref() == Some(sid.as_str())
                && same_target(&other.target, &row.target)
        })
        .collect();
    for index in stale {
        let other = ledger.view.rows[index].0.clone();
        if let Some(object) = open_target(&other.target, true)?
            && object.volume == other.volume
            && object.file_id == other.file_id
        {
            unperform(paths, &object, &other)?;
        }
        ledger.mark(index, RowState::Removed)?;
    }
    Ok(())
}
