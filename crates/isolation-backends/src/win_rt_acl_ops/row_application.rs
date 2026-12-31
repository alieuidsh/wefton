//! Ledger row application to disk entries and ledger reconcile.
use super::*;

pub(super) fn subject(target: &AclTarget) -> String {
    match target {
        AclTarget::File(p) => p.clone(),
        AclTarget::RegistryKey(k) => format!("HKCU\\{k}"),
    }
}

pub(super) fn open_target(target: &AclTarget, write: bool) -> Result<Option<Object>, WeftonError> {
    match target {
        AclTarget::File(p) => os::open_file(Path::new(p), write),
        AclTarget::RegistryKey(k) => os::open_key(k, write),
    }
}

/// `path` is `root` or below it (case-insensitive, `\` separators).
pub(super) fn within(path: &str, root: &str) -> bool {
    let n = root.len();
    path.get(..n)
        .is_some_and(|head| head.eq_ignore_ascii_case(root))
        && (path.len() == n || path.as_bytes().get(n) == Some(&b'\\'))
}

fn propagates(paths: &Paths, target: &AclTarget, inherit: u8) -> bool {
    match target {
        AclTarget::RegistryKey(_) => true,
        AclTarget::File(p) => {
            inherit != 0
                && ((within(p, &paths.data_text) && p.len() > paths.data_text.len())
                    || paths.managed.iter().any(|root| within(p, root)))
        }
    }
}

fn ace_type(kind: AclRowKind) -> u8 {
    u8::from(kind == AclRowKind::Deny)
}

fn label_text(label: Option<os::Label>) -> String {
    label.map_or_else(|| "none".to_string(), |(r, m, f)| format!("{r}:{m}:{f}"))
}

pub(super) fn parse_label(text: &str) -> Option<Option<os::Label>> {
    if text == "none" {
        return Some(None);
    }
    let mut it = text.split(':');
    let label = (
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    );
    it.next().is_none().then_some(Some(label))
}

fn broad_allow(dacl: &Dacl) -> bool {
    let broad = os::broad_sids();
    dacl.aces
        .iter()
        .any(|a| a.ace_type == 0 && a.explicit() && broad.contains(&a.sid))
}

/// An explicit allow or deny entry exactly as a ledger row records it: SID, type, mask and the
/// whole ACE flags byte.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    sid: Vec<u8>,
    ace_type: u8,
    mask: u32,
    flags: u8,
}

impl Entry {
    pub(super) fn of(row: &LedgerRow) -> Result<Self, WeftonError> {
        let sid = row
            .sid
            .as_deref()
            .and_then(sid_text_to_bytes)
            .ok_or_else(|| {
                failure(
                    ErrorCode::IntegrityFailure,
                    "acl_ledger_corrupt",
                    &subject(&row.target),
                )
            })?;
        Ok(Self {
            sid,
            ace_type: ace_type(row.kind),
            mask: row.mask,
            flags: row.inherit,
        })
    }

    /// Equal on SID, type, mask and every flag bit. Only explicit entries are this entry: a
    /// recorded row is always written explicitly, so its flags never carry INHERITED_ACE.
    fn is(&self, ace: &RawAce) -> bool {
        ace.explicit()
            && ace.sid == self.sid
            && ace.ace_type == self.ace_type
            && ace.mask == self.mask
            && ace.flags == self.flags
    }
}

pub(super) fn present(object: &Object, row: &LedgerRow) -> Result<bool, WeftonError> {
    let name = subject(&row.target);
    match row.kind {
        AclRowKind::Allow | AclRowKind::Deny => {
            let entry = Entry::of(row)?;
            let dacl = os::read_dacl(object, &name)?;
            Ok(dacl.aces.iter().any(|a| entry.is(a)))
        }
        AclRowKind::Label => {
            Ok(os::read_label(object, &name)? == Some((LABEL_LOW_RID, row.mask, row.inherit)))
        }
        AclRowKind::Protect => {
            let dacl = os::read_dacl(object, &name)?;
            Ok(dacl.protected() && !broad_allow(&dacl))
        }
    }
}

fn perform(paths: &Paths, object: &Object, row: &LedgerRow) -> Result<(), WeftonError> {
    let name = subject(&row.target);
    match row.kind {
        AclRowKind::Allow | AclRowKind::Deny => {
            let sid = row
                .sid
                .as_deref()
                .and_then(sid_text_to_bytes)
                .ok_or_else(|| failure(ErrorCode::IntegrityFailure, "acl_ledger_corrupt", &name))?;
            let dacl = os::read_dacl(object, &name)?;
            let mut aces = dacl.aces.clone();
            if aces.iter().any(|a| a.explicit() && a.sid == sid) {
                return Err(failure(ErrorCode::Conflict, "acl_unexpected_ace", &name));
            }
            let ace = RawAce::new(ace_type(row.kind), row.inherit, row.mask, &sid);
            let at = if row.kind == AclRowKind::Deny {
                0
            } else {
                aces.iter()
                    .position(|a| !a.explicit())
                    .unwrap_or(aces.len())
            };
            aces.insert(at, ace);
            os::write_dacl(
                object,
                &name,
                &aces,
                &dacl,
                propagates(paths, &row.target, row.inherit),
            )?;
        }
        AclRowKind::Label => {
            os::write_label(object, &name, Some((LABEL_LOW_RID, row.mask, row.inherit)))?;
        }
        AclRowKind::Protect => {
            let dacl = os::read_dacl(object, &name)?;
            if broad_allow(&dacl) {
                return Err(failure(ErrorCode::Forbidden, "data_dir_acl_open", &name));
            }
            os::protect_owner_system(object, &name, &dacl.aces)?;
        }
    }
    if present(object, row)? {
        Ok(())
    } else {
        Err(failure(ErrorCode::IoError, "acl_apply_unverified", &name))
    }
}

pub(super) fn unperform(
    paths: &Paths,
    object: &Object,
    row: &LedgerRow,
) -> Result<bool, WeftonError> {
    let name = subject(&row.target);
    match row.kind {
        AclRowKind::Allow | AclRowKind::Deny => {
            remove_one(paths, object, &row.target, &Entry::of(row)?)
        }
        AclRowKind::Label => {
            let prior =
                row.prior.as_deref().and_then(parse_label).ok_or_else(|| {
                    failure(ErrorCode::IntegrityFailure, "acl_ledger_corrupt", &name)
                })?;
            if os::read_label(object, &name)? == prior {
                return Ok(false);
            }
            os::write_label(object, &name, prior)?;
            Ok(true)
        }
        AclRowKind::Protect => Ok(false),
    }
}

/// Removes exactly one explicit entry equal to `entry`: the one a ledger row identifies. Any
/// other entry, for the same SID or an equal duplicate, stays. Returns whether one was removed.
pub(super) fn remove_one(
    paths: &Paths,
    object: &Object,
    target: &AclTarget,
    entry: &Entry,
) -> Result<bool, WeftonError> {
    let name = subject(target);
    let dacl = os::read_dacl(object, &name)?;
    let before = dacl.aces.iter().filter(|a| entry.is(a)).count();
    let Some(at) = dacl.aces.iter().position(|a| entry.is(a)) else {
        return Ok(false);
    };
    let mut kept = dacl.aces.clone();
    kept.remove(at);
    os::write_dacl(
        object,
        &name,
        &kept,
        &dacl,
        propagates(paths, target, entry.flags),
    )?;
    let after = os::read_dacl(object, &name)?;
    if after.aces.iter().filter(|a| entry.is(a)).count() + 1 != before {
        return Err(failure(ErrorCode::IoError, "acl_apply_unverified", &name));
    }
    Ok(true)
}

/// Revoke only: removes every explicit entry `pick` selects (each one carrying this install's
/// SID prefix), after the ledger rows were undone one entry each.
pub(super) fn sweep_explicit(
    paths: &Paths,
    object: &Object,
    target: &AclTarget,
    pick: &dyn Fn(&RawAce) -> bool,
) -> Result<bool, WeftonError> {
    let name = subject(target);
    let dacl = os::read_dacl(object, &name)?;
    let hits: Vec<&RawAce> = dacl
        .aces
        .iter()
        .filter(|a| a.explicit() && pick(a))
        .collect();
    if hits.is_empty() {
        return Ok(false);
    }
    let inherit = hits.iter().fold(0u8, |acc, a| acc | a.flags);
    let kept: Vec<RawAce> = dacl
        .aces
        .iter()
        .filter(|a| !(a.explicit() && pick(a)))
        .cloned()
        .collect();
    os::write_dacl(
        object,
        &name,
        &kept,
        &dacl,
        propagates(paths, target, inherit),
    )?;
    let after = os::read_dacl(object, &name)?;
    if after.aces.iter().any(|a| a.explicit() && pick(a)) {
        return Err(failure(ErrorCode::IoError, "acl_apply_unverified", &name));
    }
    Ok(true)
}

pub(super) fn apply_row(
    paths: &Paths,
    ledger: &mut Ledger,
    row: &AclRow,
    progress: &mut dyn AclProgress,
) -> Result<bool, WeftonError> {
    if ledger.view.live_match(row).is_some() {
        return Ok(false);
    }
    let name = subject(&row.target);
    let object = open_target(&row.target, true)?
        .ok_or_else(|| failure(ErrorCode::NotFound, "acl_object_missing", &name))?;
    let prior = match row.kind {
        AclRowKind::Label => Some(label_text(os::read_label(&object, &name)?)),
        _ => None,
    };
    let prefix = ledger.view.prefix;
    let entry = LedgerRow {
        seq: ledger.view.next_seq(),
        target: row.target.clone(),
        volume: object.volume,
        file_id: object.file_id,
        kind: row.kind,
        sid: row.rid.map(|rid| prefix.sid_text(rid)),
        mask: row.mask,
        inherit: row.inherit,
        owner: row.owner.clone(),
        prior,
    };
    let index = ledger.intent(entry.clone())?;
    progress.intent_durable(&entry);
    if !present(&object, &entry)? {
        perform(paths, &object, &entry)?;
    }
    progress.ace_written(&entry);
    ledger.mark(index, RowState::Done)?;
    Ok(true)
}

pub(super) fn reconcile_locked(
    paths: &Paths,
    ledger: &mut Ledger,
) -> Result<ReconcileReport, WeftonError> {
    let mut report = ReconcileReport {
        torn_tail_dropped: ledger.drop_torn_tail()?,
        ..ReconcileReport::default()
    };
    for index in 0..ledger.view.rows.len() {
        let (row, state) = ledger.view.rows[index].clone();
        if state == RowState::Removed {
            continue;
        }
        let object = match open_target(&row.target, true)? {
            Some(o) if o.volume == row.volume && o.file_id == row.file_id => o,
            _ => {
                ledger.mark(index, RowState::Removed)?;
                report.retired += 1;
                continue;
            }
        };
        let on_disk = present(&object, &row)?;
        if !on_disk {
            perform(paths, &object, &row)?;
        }
        if state == RowState::Intent {
            ledger.mark(index, RowState::Done)?;
            report.completed += 1;
        } else if !on_disk {
            report.reapplied += 1;
        }
    }
    Ok(report)
}
