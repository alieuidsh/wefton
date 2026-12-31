//! Install setup, spaces, the leader key, and the registry key survey.
use super::*;

pub(super) fn ensure_dir(path: &Path) -> Result<(), WeftonError> {
    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(failure(
            ErrorCode::IoError,
            "acl_os_call_failed",
            &path.to_string_lossy(),
        )),
    }
}

/// The leader key file in the owner-only control folder.
pub const LEADER_KEY_FILE: &str = "leader.key";
const LEADER_KEY_BYTES: usize = 32;

/// The leader key: 32 random bytes in the control folder, stored protected for the signed-in
/// user, so no agent token can open it and no other account can read it. Created once; a key
/// that is there must read back as 32 bytes, else setup refuses and changes nothing.
fn ensure_leader_key(control: &Path) -> Result<(), WeftonError> {
    let path = control.join(LEADER_KEY_FILE);
    let name = path.to_string_lossy().to_string();
    let unreadable = || failure(ErrorCode::IntegrityFailure, "leader_key_unreadable", &name);
    use wefton_state_ports::filesystem::{AcquisitionRequest, PinnedEntry as _};
    let pin = wefton_host_state::fs_identity::checked_path(control, false)?;
    let boundary =
        wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
            registered_source: control.to_owned(),
            authorized_identity: pin.identity().ok_or_else(unreadable)?,
        })?;
    let relative = Path::new(LEADER_KEY_FILE);
    match boundary.stat(relative).map_err(|_| unreadable())? {
        Some(identity) => {
            let entry = boundary
                .acquire_owned(relative, &identity, "setup-leader")
                .map_err(|_| unreadable())?;
            let stored = entry.read_bounded(64 * 1024).map_err(|_| unreadable())?;
            let key =
                wefton_host_state::user_secret::unprotect(&stored).map_err(|_| unreadable())?;
            if key.len() != LEADER_KEY_BYTES {
                return Err(unreadable());
            }
            Ok(())
        }
        None => {
            let io = || failure(ErrorCode::IoError, "acl_os_call_failed", &name);
            let mut key = [0u8; LEADER_KEY_BYTES];
            getrandom::fill(&mut key).map_err(|_| io())?;
            let stored = wefton_host_state::user_secret::protect(&key);
            key.fill(0);
            let stored = stored.map_err(|_| io())?;
            // Written next to the key and renamed into place under the setup lock: a crash
            // leaves no half-written key.
            let mut target = boundary.new_child_destination(relative)?;
            wefton_state_ports::filesystem::publish_setup(
                boundary.as_ref(),
                Path::new(""),
                &stored,
                target.as_mut(),
            )
            .map(drop)
        }
    }
}

/// For doctor: `(agent SID, environment SID, restricting SIDs)` of a launch of this install,
/// with an agent SID no agent holds, so a check sees only what every agent could read. `None`
/// before setup. Reads only, without the ledger lock.
pub fn probe_launch_sids(
    data: &Path,
) -> Result<Option<(String, String, Vec<String>)>, WeftonError> {
    let paths = Paths::new(data)?;
    let Some(record) = read_record(&paths.control)? else {
        return Ok(None);
    };
    let agent = record.prefix.sid_text(u32::MAX);
    let environment = record.prefix.sid_text(ENVIRONMENT_RID);
    let plan = wefton_process::win_process::RestrictedTokenPlan::new(&agent, &environment, None)?;
    Ok(Some((agent, environment, plan.restricting_sids())))
}

/// The leader key as doctor sees it, read only: `present` (reads back as 32 bytes for the
/// signed-in user), `missing` or `unreadable`.
pub fn leader_key_state(data: &Path) -> &'static str {
    let Ok(paths) = Paths::new(data) else {
        return "unreadable";
    };
    match std::fs::read(paths.control.join(LEADER_KEY_FILE)) {
        Ok(stored) => match wefton_host_state::user_secret::unprotect(&stored) {
            Ok(mut key) => {
                let whole = key.len() == LEADER_KEY_BYTES;
                key.fill(0);
                if whole { "present" } else { "unreadable" }
            }
            Err(_) => "unreadable",
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
        Err(_) => "unreadable",
    }
}

fn ensure_control(paths: &Paths) -> Result<(), WeftonError> {
    ensure_dir(&paths.control)?;
    let name = paths.control.to_string_lossy().to_string();
    let object = os::open_file(&paths.control, true)?
        .ok_or_else(|| failure(ErrorCode::NotFound, "acl_object_missing", &name))?;
    let dacl = os::read_dacl(&object, &name)?;
    let user = os::current_user_sid()?;
    let system: Vec<u8> = vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    let owner_only = dacl.protected()
        && dacl
            .aces
            .iter()
            .all(|a| a.ace_type == 0 && (a.sid == user || a.sid == system));
    if !owner_only {
        os::protect_owner_system(&object, &name, &[])?;
    }
    Ok(())
}

pub(super) fn ancestors_of(paths: &Paths) -> Result<Vec<(String, bool)>, WeftonError> {
    let broad = os::broad_sids();
    let mut out = Vec::new();
    let mut current = paths.data.parent();
    let mut chain = Vec::new();
    while let Some(p) = current {
        chain.push(p.to_path_buf());
        current = p.parent();
    }
    for path in chain.into_iter().rev() {
        let mut text = path.to_string_lossy().to_string();
        if text.len() == 2 {
            text.push('\\');
        }
        let object = os::open_file(Path::new(&text), false)?
            .ok_or_else(|| failure(ErrorCode::NotFound, "acl_object_missing", &text))?;
        let dacl = os::read_dacl(&object, &text)?;
        let listable = os::rights_for(&dacl, &broad) & 0xa1 == 0xa1;
        out.push((text, listable));
    }
    Ok(out)
}

/// The keys that exist and whose access list the owner can change. A key only an administrator
/// can re-ACL is left out (setup changes nothing there and still succeeds); doctor and setup name
/// it with `registry_keys_needing_admin`.
fn existing_keys(keys: &[String]) -> Result<Vec<String>, WeftonError> {
    let mut out = Vec::new();
    for key in keys {
        if key_state(key)? == KeyState::Changeable {
            out.push(key.clone());
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyState {
    Missing,
    Changeable,
    AdminOnly,
}

/// Whether a red key exists and whether the owner can change its access list. Access denied on
/// reading or on changing the security means only an administrator can.
pub(super) fn key_state(key: &str) -> Result<KeyState, WeftonError> {
    let denied = |error: &WeftonError| {
        matches!(
            error.details.get("osError"),
            Some(wefton_foundation::core_error::JsonValue::String(code)) if code == "5"
        )
    };
    match os::open_key(key, false) {
        Ok(None) => return Ok(KeyState::Missing),
        Ok(Some(_)) => {}
        Err(error) if denied(&error) => return Ok(KeyState::AdminOnly),
        Err(error) => return Err(error),
    }
    match os::open_key(key, true) {
        Ok(Some(_)) => Ok(KeyState::Changeable),
        Ok(None) => Ok(KeyState::Missing),
        Err(error) if denied(&error) => Ok(KeyState::AdminOnly),
        Err(error) => Err(error),
    }
}

/// Red registry keys (of `keys`) that exist but whose access list only an administrator can
/// change: no agent deny can be written there by the owner. Reads only.
pub fn registry_keys_needing_admin(keys: &[String]) -> Result<Vec<String>, WeftonError> {
    let mut out = Vec::new();
    for key in keys {
        if key_state(key)? == KeyState::AdminOnly {
            out.push(key.clone());
        }
    }
    Ok(out)
}

fn login_folders(paths: &Paths) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(logins_dir(&paths.data_text)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| valid_folder_id(n))
        .take(MAX_LOGIN_FOLDERS)
        .collect();
    out.sort();
    out
}

pub fn setup(
    data: &Path,
    registry_keys: &[String],
    planner: Planner<'_, InstallFacts>,
    progress: &mut dyn AclProgress,
) -> Result<SetupReport, WeftonError> {
    let paths = Paths::new(data)?;
    if let Some(parent) = paths.data.parent() {
        std::fs::create_dir_all(parent).map_err(|_| {
            failure(
                ErrorCode::IoError,
                "acl_os_call_failed",
                &parent.to_string_lossy(),
            )
        })?;
    }
    ensure_dir(&paths.data)?;
    ensure_control(&paths)?;
    for dir in [
        spaces_dir(&paths.data_text),
        runtimes_dir(&paths.data_text),
        logins_dir(&paths.data_text),
    ] {
        ensure_dir(Path::new(&dir))?;
    }
    let _lock = lock(&paths.control)?;
    ensure_leader_key(&paths.control)?;
    let mut record = match read_record(&paths.control)? {
        Some(record) => record,
        None => {
            let mut bytes = [0u8; 12];
            getrandom::fill(&mut bytes)
                .map_err(|_| failure(ErrorCode::IoError, "acl_os_call_failed", "random"))?;
            let record = InstallRecord::new(InstallPrefix::from_random(bytes));
            write_record(&paths.control, &record)?;
            record
        }
    };
    let mut ledger = Ledger::open(&paths.control, &record.prefix)?;
    let reconcile = reconcile_locked(&paths, &mut ledger)?;
    let before = record.clone();
    let logins = login_folders(&paths)
        .into_iter()
        .map(|rt| record.login_rid(&rt).map(|rid| (rt, rid)))
        .collect::<Result<Vec<_>, _>>()?;
    if record != before {
        write_record(&paths.control, &record)?;
    }
    let agents = record
        .agents
        .iter()
        .filter(|(id, _)| Path::new(&space_dir(&paths.data_text, id)).is_dir())
        .map(|(id, rid)| (id.clone(), *rid))
        .collect();
    let facts = InstallFacts {
        data_dir: paths.data_text.clone(),
        prefix: record.prefix,
        ancestors: ancestors_of(&paths)?,
        agents,
        logins,
        registry_keys: existing_keys(registry_keys)?,
    };
    let rows = planner(&facts)?;
    retire_unplanned_ancestor_rows(&paths, &mut ledger, &facts.ancestors, &rows)?;
    let mut written = 0;
    for row in &rows {
        if apply_row(&paths, &mut ledger, row, progress)? {
            written += 1;
        }
    }
    Ok(SetupReport {
        prefix: record.prefix.text(),
        rows_planned: rows.len(),
        rows_written: written,
        reconcile,
    })
}

/// Takes back an install entry on a data-folder ancestor that the plan no longer holds.
fn retire_unplanned_ancestor_rows(
    paths: &Paths,
    ledger: &mut Ledger,
    ancestors: &[(String, bool)],
    planned: &[AclRow],
) -> Result<(), WeftonError> {
    let norm = |text: &str| text.trim_end_matches('\\').to_ascii_lowercase();
    let above: Vec<String> = ancestors.iter().map(|(path, _)| norm(path)).collect();
    let kept: Vec<u64> = planned
        .iter()
        .filter_map(|row| ledger.view.live_match(row).map(|(entry, _)| entry.seq))
        .collect();
    for index in 0..ledger.view.rows.len() {
        let (row, state) = ledger.view.rows[index].clone();
        if state == RowState::Removed
            || row.owner != RowOwner::Install
            || row.kind != AclRowKind::Allow
            || kept.contains(&row.seq)
            || !above.contains(&norm(&subject(&row.target)))
        {
            continue;
        }
        if let Some(object) = open_target(&row.target, true)?
            && object.volume == row.volume
            && object.file_id == row.file_id
        {
            unperform(paths, &object, &row)?;
        }
        ledger.mark(index, RowState::Removed)?;
    }
    Ok(())
}

pub fn create_space(
    data: &Path,
    agent: &str,
    planner: Planner<'_, (String, u32)>,
    progress: &mut dyn AclProgress,
) -> Result<SpaceReport, WeftonError> {
    let paths = Paths::new(data)?;
    if !valid_folder_id(agent) {
        return Err(failure(ErrorCode::InvalidInput, "acl_plan_refused", agent));
    }
    let _lock = lock(&paths.control)?;
    let mut record = installed(&paths)?;
    let mut ledger = Ledger::open(&paths.control, &record.prefix)?;
    ledger.drop_torn_tail()?;
    let rid = record.agent_rid(agent)?;
    write_record(&paths.control, &record)?;
    let path = space_dir(&paths.data_text, agent);
    ensure_dir(Path::new(&path))?;
    let rows = planner(&(paths.data_text.clone(), rid))?;
    let mut written = 0;
    for row in &rows {
        if apply_row(&paths, &mut ledger, row, progress)? {
            written += 1;
        }
    }
    Ok(SpaceReport {
        agent: agent.to_string(),
        sid: record.prefix.sid_text(rid),
        path,
        rows_written: written,
    })
}

pub fn retire_space(data: &Path, agent: &str) -> Result<usize, WeftonError> {
    let paths = Paths::new(data)?;
    if !valid_folder_id(agent) {
        return Err(failure(ErrorCode::InvalidInput, "acl_plan_refused", agent));
    }
    let _lock = lock(&paths.control)?;
    let mut record = installed(&paths)?;
    let mut ledger = Ledger::open(&paths.control, &record.prefix)?;
    reconcile_locked(&paths, &mut ledger)?;
    let owner = RowOwner::Agent(agent.to_string());
    let rows: Vec<usize> = (0..ledger.view.rows.len())
        .filter(|i| {
            let (row, state) = &ledger.view.rows[*i];
            row.owner == owner && *state != RowState::Removed
        })
        .collect();
    if rows.is_empty() && !record.agents.contains_key(agent) {
        return Err(failure(ErrorCode::NotFound, "acl_space_unknown", agent));
    }
    let path = space_dir(&paths.data_text, agent);
    // Entries outside the space (launch folders, runtime images) go first; the rest go with it.
    for index in &rows {
        let row = ledger.view.rows[*index].0.clone();
        let AclTarget::File(target) = &row.target else {
            continue;
        };
        if within(target, &path) {
            continue;
        }
        if let Some(object) = open_target(&row.target, true)?
            && object.volume == row.volume
            && object.file_id == row.file_id
        {
            unperform(&paths, &object, &row)?;
        }
    }
    if let Some(object) = os::open_file(Path::new(&path), false)? {
        let recorded = rows.iter().any(|i| {
            let row = &ledger.view.rows[*i].0;
            row.volume == object.volume && row.file_id == object.file_id
        });
        if !recorded || !object.is_dir {
            return Err(failure(ErrorCode::Conflict, "acl_object_replaced", &path));
        }
        drop(object);
        std::fs::remove_dir_all(&path)
            .map_err(|_| failure(ErrorCode::IoError, "acl_os_call_failed", &path))?;
    }
    for index in &rows {
        ledger.mark(*index, RowState::Removed)?;
    }
    record.agents.remove(agent);
    write_record(&paths.control, &record)?;
    Ok(rows.len())
}
