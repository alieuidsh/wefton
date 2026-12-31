//! Revoke, audit, and recorded-entry queries.
use super::*;

fn prefix_aces_on(
    prefix: &InstallPrefix,
    object: &Object,
    target: &AclTarget,
) -> Result<Vec<DiskAce>, WeftonError> {
    let dacl = os::read_dacl(object, &subject(target))?;
    Ok(dacl
        .aces
        .iter()
        .filter_map(|a| {
            let rid = prefix.rid_of(&a.sid)?;
            let kind = match a.ace_type {
                0 => AclRowKind::Allow,
                1 => AclRowKind::Deny,
                _ => return None,
            };
            Some(DiskAce {
                target: target.clone(),
                kind,
                sid: prefix.sid_text(rid),
                mask: a.mask,
                // The whole flags byte but INHERITED_ACE, which `inherited` carries apart.
                inherit: a.flags & !os::INHERITED_ACE,
                inherited: !a.explicit(),
            })
        })
        .collect())
}

fn candidates(
    paths: &Paths,
    ledger: &LedgerView,
    keys: &[String],
) -> Result<(Vec<AclTarget>, bool), WeftonError> {
    let mut out: Vec<AclTarget> = ledger.rows.iter().map(|(r, _)| r.target.clone()).collect();
    // A key only an administrator can re-ACL never got an entry from this install.
    for key in keys {
        if key_state(key)? == KeyState::Changeable {
            out.push(AclTarget::RegistryKey(key.clone()));
        }
    }
    for (path, _) in ancestors_of(paths)? {
        out.push(AclTarget::File(path));
    }
    let deadline = Instant::now() + WALK_MAX_TIME;
    let mut budget = WALK_MAX_ENTRIES;
    let mut truncated = false;
    let mut stack = vec![(paths.data.clone(), 0usize)];
    out.push(AclTarget::File(paths.data_text.clone()));
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if budget == 0 || Instant::now() >= deadline || depth >= WALK_MAX_DEPTH {
                truncated = true;
                break;
            }
            budget -= 1;
            let path = entry.path();
            out.push(AclTarget::File(path.to_string_lossy().to_string()));
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            use std::os::windows::fs::MetadataExt;
            if meta.is_dir() && meta.file_attributes() & 0x400 == 0 {
                stack.push((path, depth + 1));
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|t| seen.insert(subject(t).to_ascii_lowercase()));
    Ok((out, truncated))
}

pub fn revoke_all(data: &Path, registry_keys: &[String]) -> Result<RevokeReport, WeftonError> {
    let paths = Paths::new(data)?;
    let _lock = lock(&paths.control)?;
    let record = installed(&paths)?;
    let mut ledger = Ledger::open(&paths.control, &record.prefix)?;
    ledger.drop_torn_tail()?;
    let mut report = RevokeReport {
        rows_removed: 0,
        swept_removed: 0,
        labels_restored: 0,
        remaining: Vec::new(),
        labels_not_restored: Vec::new(),
        truncated: false,
        window_entries_removed: 0,
    };
    for index in (0..ledger.view.rows.len()).rev() {
        let (row, state) = ledger.view.rows[index].clone();
        if state == RowState::Removed {
            continue;
        }
        if let Some(object) = open_target(&row.target, true)?
            && object.volume == row.volume
            && object.file_id == row.file_id
            && unperform(&paths, &object, &row)?
            && row.kind == AclRowKind::Label
        {
            report.labels_restored += 1;
        }
        ledger.mark(index, RowState::Removed)?;
        report.rows_removed += 1;
    }
    let (targets, truncated) = candidates(&paths, &ledger.view, registry_keys)?;
    report.truncated = truncated;
    let prefix = record.prefix;
    for target in &targets {
        let carries = match open_target(target, false)? {
            Some(object) => prefix_aces_on(&prefix, &object, target)?
                .iter()
                .any(|a| !a.inherited),
            None => false,
        };
        if !carries {
            continue;
        }
        let Some(object) = open_target(target, true)? else {
            continue;
        };
        if sweep_explicit(&paths, &object, target, &|a: &RawAce| {
            prefix.rid_of(&a.sid).is_some()
        })? {
            report.swept_removed += 1;
        }
    }
    for target in &targets {
        if let Some(object) = open_target(target, false)?
            && !prefix_aces_on(&record.prefix, &object, target)?.is_empty()
        {
            report.remaining.push(subject(target));
        }
    }
    for (row, _) in ledger
        .view
        .rows
        .iter()
        .filter(|(r, _)| r.kind == AclRowKind::Label)
    {
        let prior = row.prior.as_deref().and_then(parse_label);
        if let Some(object) = open_target(&row.target, false)?
            && object.volume == row.volume
            && object.file_id == row.file_id
            && Some(os::read_label(&object, &subject(&row.target))?) != prior
        {
            report.labels_not_restored.push(subject(&row.target));
        }
    }
    report.window_entries_removed = wefton_process::win_process::revoke_window_objects(
        &record.prefix.sid_text(ENVIRONMENT_RID),
    )?;
    Ok(report)
}

pub fn audit(data: &Path, registry_keys: &[String], fix: bool) -> Result<AuditReport, WeftonError> {
    let paths = Paths::new(data)?;
    // A read-only audit of a folder with no install record has nothing to read and creates
    // nothing (not even the ledger lock).
    if !paths.control.is_dir() || (!fix && !paths.control.join(INSTALL_FILE).is_file()) {
        return Ok(AuditReport::default());
    }
    let _lock = lock(&paths.control)?;
    let Some(record) = read_record(&paths.control)? else {
        return Ok(AuditReport::default());
    };
    let ledger = Ledger::open(&paths.control, &record.prefix)?;
    let view = &ledger.view;
    let mut report = AuditReport {
        installed: true,
        ..AuditReport::default()
    };
    for (row, _) in view.live() {
        report.live_rows += 1;
        let ok = match open_target(&row.target, false)? {
            Some(o) if o.volume == row.volume && o.file_id == row.file_id => present(&o, row)?,
            _ => false,
        };
        if !ok {
            report.missing.push(Finding {
                reason: "space_acl_drift",
                target: row.target.clone(),
                sid: row.sid.clone(),
                kind: wefton_contracts::win_acl_records::kind_name(&row.target, row.kind),
                mask: row.mask,
                inherit: row.inherit,
            });
        }
    }
    let (targets, truncated) = candidates(&paths, view, registry_keys)?;
    report.truncated = truncated;
    // Each explicit entry on disk answers at most one ledger row and each row at most one
    // entry: a live row first, else a closed row written on this very object. A closed row
    // whose entry is still there is an orphan that `fix` removes (that one entry only). An
    // entry no row records is reported and never removed: nothing proves this install wrote it.
    let mut answered = vec![false; view.rows.len()];
    let mut removable = Vec::new();
    for target in &targets {
        let Some(object) = open_target(target, false)? else {
            continue;
        };
        for ace in prefix_aces_on(&record.prefix, &object, target)?
            .into_iter()
            .filter(|a| !a.inherited)
        {
            report.explicit_aces += 1;
            let equal = |r: &LedgerRow| {
                same_target(&r.target, &ace.target)
                    && r.kind == ace.kind
                    && r.sid.as_deref() == Some(ace.sid.as_str())
                    && r.mask == ace.mask
                    && r.inherit == ace.inherit
            };
            let live = (0..view.rows.len()).find(|&i| {
                !answered[i] && view.rows[i].1 != RowState::Removed && equal(&view.rows[i].0)
            });
            let closed = || {
                (0..view.rows.len()).find(|&i| {
                    let row = &view.rows[i].0;
                    !answered[i]
                        && view.rows[i].1 == RowState::Removed
                        && equal(row)
                        && (row.volume, row.file_id) == (object.volume, object.file_id)
                })
            };
            let finding = |reason| Finding {
                reason,
                target: ace.target.clone(),
                sid: Some(ace.sid.clone()),
                kind: wefton_contracts::win_acl_records::kind_name(&ace.target, ace.kind),
                mask: ace.mask,
                inherit: ace.inherit,
            };
            if let Some(index) = live {
                answered[index] = true;
            } else if let Some(index) = closed() {
                answered[index] = true;
                report.orphans.push(finding("acl_orphan_ace"));
                removable.push(view.rows[index].0.clone());
            } else {
                report.unrecorded.push(finding("acl_unrecorded_ace"));
            }
        }
    }
    if fix {
        for row in &removable {
            let Some(object) = open_target(&row.target, true)? else {
                continue;
            };
            if (object.volume, object.file_id) == (row.volume, row.file_id)
                && remove_one(&paths, &object, &row.target, &Entry::of(row)?)?
            {
                report.orphans_removed += 1;
            }
        }
    }
    Ok(report)
}

/// One allow entry this install's ledger records as written on a folder, exactly as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantedEntry {
    /// The folder the entry was written on, in drive form (`C:\...`).
    pub path: String,
    pub sid: Vec<u8>,
    pub mask: u32,
    /// The whole ACE flags byte as written; a recorded entry is explicit, so never
    /// INHERITED_ACE.
    pub flags: u8,
}

impl GrantedEntry {
    /// Whether the allow entry `(sid, mask, flags)` read on `object` is this recorded entry. On
    /// the folder itself it must be the explicit entry, equal on SID, mask and every flag bit.
    /// On an object below the folder it must be the copy Windows derives from this entry by
    /// inheritance: equal on SID and mask, with exactly the derived flags (INHERITED_ACE
    /// included). Anything else, anywhere else, is not this entry.
    pub fn admits(&self, object: &Path, directory: bool, sid: &[u8], mask: u32, flags: u8) -> bool {
        let Ok(object) = drive_text(object) else {
            return false;
        };
        if sid != self.sid.as_slice() || mask != self.mask {
            return false;
        }
        if object.eq_ignore_ascii_case(&self.path) {
            flags == self.flags
        } else if within(&object, &self.path) && object.len() > self.path.len() {
            inherited_flags(self.flags, directory) == Some(flags)
        } else {
            false
        }
    }
}

/// The flags of the copy an inheritable entry with `flags` leaves on an object below it, or
/// `None` when it leaves none there. Only the four inheritance bits are defined here; an entry
/// with any other bit is never treated as reaching below.
fn inherited_flags(flags: u8, directory: bool) -> Option<u8> {
    const OBJECT: u8 = 0x1;
    const CONTAINER: u8 = 0x2;
    const NO_PROPAGATE: u8 = 0x4;
    const INHERIT_ONLY: u8 = 0x8;
    if flags & !0x0f != 0 {
        return None;
    }
    let propagate = flags & NO_PROPAGATE == 0;
    if !directory {
        return (flags & OBJECT != 0).then_some(os::INHERITED_ACE);
    }
    if flags & CONTAINER != 0 {
        Some(
            os::INHERITED_ACE
                | if propagate {
                    flags & (OBJECT | CONTAINER)
                } else {
                    0
                },
        )
    } else if flags & OBJECT != 0 && propagate {
        Some(os::INHERITED_ACE | OBJECT | INHERIT_ONLY)
    } else {
        None
    }
}

/// The allow entries this install's ledger records as written (a completed row) on `folder`
/// for wefton's own agent, environment and login SIDs, which no logon carries. A folder that
/// must stay owner-only (a login, a host-only folder holding a runtime image) may carry these
/// exact entries and nothing else. Without a setup or a ledger, none.
pub fn granted_entries(data: &Path, folder: &Path) -> Result<Vec<GrantedEntry>, WeftonError> {
    let paths = Paths::new(data)?;
    let Some(record) = read_record(&paths.control)? else {
        return Ok(Vec::new());
    };
    let bytes = match std::fs::read(paths.control.join(LEDGER_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(failure(ErrorCode::IoError, "acl_ledger_io", LEDGER_FILE)),
    };
    let view = parse_ledger(&bytes)?;
    let folder = drive_text(folder)?;
    Ok(view
        .rows
        .iter()
        .filter(|(row, state)| {
            *state == RowState::Done
                && row.kind == AclRowKind::Allow
                && matches!(&row.target, AclTarget::File(path) if path.eq_ignore_ascii_case(&folder))
        })
        .filter_map(|(row, _)| {
            let sid = row.sid.as_deref()?;
            record.prefix.rid_of_text(sid)?;
            Some(GrantedEntry {
                path: folder.clone(),
                sid: sid_text_to_bytes(sid)?,
                mask: row.mask,
                flags: row.inherit,
            })
        })
        .collect())
}

pub fn launch_identities(
    data: &Path,
    agent: &str,
    runtime: Option<&str>,
) -> Result<LaunchIdentities, WeftonError> {
    let paths = Paths::new(data)?;
    let record = installed(&paths)?;
    let rid = *record
        .agents
        .get(agent)
        .ok_or_else(|| failure(ErrorCode::NotFound, "acl_space_unknown", agent))?;
    let bytes = std::fs::read(paths.control.join(LEDGER_FILE))
        .map_err(|_| failure(ErrorCode::IoError, "acl_ledger_io", LEDGER_FILE))?;
    let view = parse_ledger(&bytes)?;
    let done = |owner: &RowOwner, kind: AclRowKind| {
        view.rows
            .iter()
            .any(|(r, s)| &r.owner == owner && r.kind == kind && *s == RowState::Done)
    };
    let space = space_dir(&paths.data_text, agent);
    let agent_owner = RowOwner::Agent(agent.to_string());
    if !done(&agent_owner, AclRowKind::Allow) || !done(&agent_owner, AclRowKind::Label) {
        return Err(failure(ErrorCode::Conflict, "space_acl_drift", &space));
    }
    let login = match runtime {
        None => None,
        Some(rt) => {
            let owner = RowOwner::Login(rt.to_string());
            let lrid = record
                .logins
                .get(rt)
                .copied()
                .filter(|_| done(&owner, AclRowKind::Allow));
            let lrid = lrid.ok_or_else(|| {
                failure(
                    ErrorCode::Conflict,
                    "space_acl_drift",
                    &login_dir(&paths.data_text, rt),
                )
            })?;
            Some(record.prefix.sid_bytes(lrid))
        }
    };
    Ok(LaunchIdentities {
        agent: record.prefix.sid_bytes(rid),
        environment: record.prefix.sid_bytes(ENVIRONMENT_RID),
        login,
        space: PathBuf::from(space),
    })
}
