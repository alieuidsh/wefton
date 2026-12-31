//! Stored grants that a new grant cannot pin by path.
//!
//! A stored grant whose object is confirmed gone cannot overlap anything, so it never
//! blocks a new grant. When every object of a record is gone and its owner process has
//! exited, the record is stale: the new grant removes it (with its profile and any
//! traverse entry left on a present parent folder), writes one line to the grant audit
//! file and prints one notice. A record is never removed while an object it names still
//! exists. Every other grant that cannot be checked refuses with one line that names the
//! record, its folder, and the command that clears it.
//!
//! Removal can be repeated after a crash at any step. The audit line is written before
//! the first change, every step after it treats work already done as done, and removing
//! the record file is the last step. A retry that finds the audit line of an interrupted
//! removal does not write it again; it adds one line saying the removal was finished.

use super::*;

/// Append-only audit file of the grant ledger; its name never ends in `.json`, so it is
/// never read as a record.
#[cfg(target_os = "windows")]
pub(super) const GRANT_AUDIT: &str = "grant-audit.jsonl";
#[cfg(target_os = "windows")]
const MAX_AUDIT_BYTES: usize = 256 * 1024;

#[cfg(all(test, target_os = "windows"))]
std::thread_local! {
    pub(super) static STALE_OBSERVER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    pub(super) static NOTICES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) enum Cause {
    Unreadable,
    Damaged,
    OutsideDataFolder,
    DriveMissing,
    AccessDenied,
    Link,
    Moved,
    MissingUnconfirmed,
    Unchecked,
}

impl Cause {
    fn code(self) -> &'static str {
        match self {
            Cause::Unreadable => "record_unreadable",
            Cause::Damaged => "record_damaged",
            Cause::OutsideDataFolder => "outside_data_folder",
            Cause::DriveMissing => "drive_missing",
            Cause::AccessDenied => "access_denied",
            Cause::Link => "link",
            Cause::Moved => "moved",
            Cause::MissingUnconfirmed => "missing_unconfirmed",
            Cause::Unchecked => "folder_unchecked",
        }
    }

    fn text(self) -> (&'static str, &'static str) {
        match self {
            Cause::Unreadable => ("the record file cannot be read", "紀錄檔無法讀取"),
            Cause::Damaged => ("the record is damaged", "紀錄已損毀"),
            Cause::OutsideDataFolder => (
                "it names a folder outside this data folder",
                "紀錄指向此資料夾以外的位置",
            ),
            Cause::DriveMissing => (
                "it names a folder on a drive that is not present",
                "紀錄指向的磁碟機不存在",
            ),
            Cause::AccessDenied => (
                "its folder cannot be opened (access denied)",
                "其資料夾無法開啟（存取被拒）",
            ),
            Cause::Link => (
                "its folder path now holds a link or junction",
                "其資料夾路徑現在是連結或連接點",
            ),
            Cause::Moved => (
                "its folder was moved or renamed and still carries the grant",
                "其資料夾已被移動或改名，仍帶有授權",
            ),
            Cause::MissingUnconfirmed => (
                "its folder is missing and the drive cannot confirm it was deleted",
                "其資料夾不在原處，且無法確認已刪除",
            ),
            Cause::Unchecked => ("its folder cannot be checked", "其資料夾無法檢查"),
        }
    }
}

/// A stored grant as seen by a new grant.
pub(super) enum Held<'a> {
    Present(CheckedRoot<'a>),
    /// The object is gone from its volume; only Windows confirms this (by object ID).
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Gone,
    Blocked(Cause),
}

pub(super) fn classify<'a>(dir: &LedgerDir, root: &'a SpaceRoot) -> Held<'a> {
    match open_and_verify(
        root,
        &dir.data_root,
        #[cfg(target_os = "windows")]
        &dir.store.data.leaf,
    ) {
        Ok(held) => Held::Present(held),
        Err(error) => classify_failure(dir, &root.identity, &error),
    }
}

fn classify_failure(
    _dir: &LedgerDir,
    _identity: &ObjectIdentity,
    error: &WeftonError,
) -> Held<'static> {
    let reason = refusal_reason(error).unwrap_or_default();
    let link = matches!(
        reason.as_str(),
        "reparse_refused" | "ancestor_reparse_refused"
    );
    match reason.as_str() {
        "access_denied" => Held::Blocked(Cause::AccessDenied),
        #[cfg(target_os = "windows")]
        "absent"
        | "identity_mismatch"
        | "reparse_refused"
        | "ancestor_reparse_refused"
        | "alias_substitution_refused" => {
            use win_impl::handles::IdLookup;
            let volume = _dir
                .store
                .data
                .parents
                .first()
                .unwrap_or(&_dir.store.data.leaf);
            match win_impl::identity_state(volume, _identity) {
                IdLookup::Absent => Held::Gone,
                IdLookup::Present if link => Held::Blocked(Cause::Link),
                IdLookup::Present => Held::Blocked(Cause::Moved),
                IdLookup::Unknown => Held::Blocked(Cause::MissingUnconfirmed),
            }
        }
        #[cfg(not(target_os = "windows"))]
        "absent" | "identity_mismatch" => Held::Blocked(Cause::MissingUnconfirmed),
        _ if link => Held::Blocked(Cause::Link),
        _ => Held::Blocked(Cause::Unchecked),
    }
}

/// Why a recorded path cannot be used: it is outside the data folder, or on a drive that
/// is not present. `None` for a path inside the data folder.
fn outside_cause(dir: &LedgerDir, path: &Path) -> Option<Cause> {
    if grant_relative(&dir.data_root, path).is_ok() {
        return None;
    }
    let drive_missing = path
        .ancestors()
        .last()
        .is_some_and(|volume| std::fs::symlink_metadata(volume).is_err());
    Some(if drive_missing {
        Cause::DriveMissing
    } else {
        Cause::OutsideDataFolder
    })
}

/// Why a record that fails validation cannot be used, and the folder it names.
pub(super) fn invalid_cause(dir: &LedgerDir, record: &LedgerRecord) -> (Cause, Option<PathBuf>) {
    record
        .grants
        .iter()
        .filter(|grant| grant.access != AccessClass::MetadataTraverse)
        .find_map(|grant| {
            outside_cause(dir, &grant.path).map(|cause| (cause, Some(grant.path.clone())))
        })
        .unwrap_or((Cause::Damaged, None))
}

fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => text.into_owned(),
    }
}

/// How the user clears a record. Grant records are only ever written on Windows, where
/// `clear-grant` removes them; elsewhere the record file can only be deleted by hand.
pub(super) fn clear_command(dir: &LedgerDir, name: &str) -> String {
    if cfg!(target_os = "windows") {
        wefton_foundation::next_command::PrintedCommand::wefton(&["sandbox", "clear-grant"])
            .arg(name)
            .flag("data-dir", shown(&dir.data_root))
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::new("rm", &[])
            .arg(shown(&dir.data_root.join(LEDGER_DIR).join(name)))
            .to_string()
    }
}

/// The one-line refusal for a record that blocks new grants.
pub(super) fn blocked(
    dir: &LedgerDir,
    name: &str,
    cause: Cause,
    folder: Option<&Path>,
) -> WeftonError {
    let (en, zh) = cause.text();
    let command = clear_command(dir, name);
    let (folder_en, folder_zh) = match folder {
        Some(path) => (
            format!(" ({})", shown(path)),
            format!("（{}）", shown(path)),
        ),
        None => (String::new(), String::new()),
    };
    let english = format!(
        "grant record {name} blocks new spaces: {en}{folder_en}; clear it with: {command} if no wefton space uses it"
    );
    let chinese = format!(
        "授權紀錄 {name} 阻擋新的空間：{zh}{folder_zh}；若沒有 wefton 空間在使用，請執行：{command}"
    );
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_owned(),
        JsonValue::String("grant_record_blocked".to_owned()),
    );
    details.insert(
        "cause".to_owned(),
        JsonValue::String(cause.code().to_owned()),
    );
    details.insert("record".to_owned(), JsonValue::String(name.to_owned()));
    if let Some(path) = folder {
        details.insert("folder".to_owned(), JsonValue::String(shown(path)));
    }
    details.insert("command".to_owned(), JsonValue::String(command));
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String(chinese.clone()),
    );
    wefton_error(
        ErrorCode::Forbidden,
        &format!("{english} / {chinese}"),
        &details,
        &held_value_registry(),
    )
}

/// A record whose every object is gone, held for removal once the check passes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) struct StaleRecord {
    pub(super) name: String,
    pub(super) record: LedgerRecord,
    pub(super) folders: Vec<PathBuf>,
}

/// Audit action written before a stale record is changed.
#[cfg(target_os = "windows")]
pub(super) const STALE_BEGIN: &str = "grant.stale_record_removal";
/// Audit action written when a retry finishes an interrupted stale removal.
#[cfg(target_os = "windows")]
pub(super) const STALE_RESUMED: &str = "grant.stale_record_removal_resumed";
/// Audit action written before `clear-grant` changes anything.
#[cfg(target_os = "windows")]
pub(super) const CLEAR_BEGIN: &str = "grant.record_clear";
/// Audit action written when `clear-grant` has done its work, with what it did.
#[cfg(target_os = "windows")]
pub(super) const CLEARED: &str = "grant.record_cleared";

/// Removes each stale record whose owner process has exited (the owner rule is applied
/// by the cleanup itself). A record that cannot be cleaned, or whose owner may still run,
/// is kept; it cannot block a grant because none of its objects exist. Every kept record
/// except one whose owner still runs gets one notice saying it was kept and why.
#[cfg(target_os = "windows")]
pub(super) fn remove_stale(dir: &LedgerDir, stale: Vec<StaleRecord>) {
    for entry in stale {
        #[cfg(test)]
        STALE_OBSERVER.with(|hook| {
            if let Some(observer) = hook.take() {
                observer();
            }
        });
        let owner = Some(entry.record.owner);
        let resumed = std::cell::Cell::new(false);
        let audit = |point: AuditPoint| match point {
            AuditPoint::Begin => match begun(dir, STALE_BEGIN, &entry.name, owner) {
                Ok(true) => {
                    resumed.set(true);
                    true
                }
                Ok(false) => append_audit(
                    dir,
                    serde_json::json!({
                        "action": STALE_BEGIN,
                        "record": entry.name,
                        "profile": entry.record.profile_name,
                        "ownerPid": entry.record.owner.pid,
                        "ownerCreation": entry.record.owner.creation,
                        "folders": entry.folders.iter().map(|p| shown(p)).collect::<Vec<_>>(),
                        "entries": entry.record.grants.len(),
                        "reason": "folders_deleted_owner_exited",
                    }),
                )
                .is_ok(),
                Err(_) => false,
            },
            AuditPoint::Commit => {
                !resumed.get()
                    || append_audit(
                        dir,
                        serde_json::json!({
                            "action": STALE_RESUMED,
                            "record": entry.name,
                            "profile": entry.record.profile_name,
                            "ownerPid": entry.record.owner.pid,
                            "ownerCreation": entry.record.owner.creation,
                        }),
                    )
                    .is_ok()
            }
        };
        let mut outcome = ReconcileOutcome::default();
        reconcile_record(
            dir,
            &entry.name,
            &entry.record,
            &mut outcome,
            Gate::Stale,
            Some(&audit),
        );
        if outcome.cleaned == 1 {
            let folders = entry
                .folders
                .iter()
                .map(|p| shown(p))
                .collect::<Vec<_>>()
                .join(", ");
            notice(&format!(
                "notice: removed stale grant record {}; its folder no longer exists: {folders} / 注意：已移除過期的授權紀錄 {}；其資料夾已不存在：{folders}",
                entry.name, entry.name
            ));
        } else if let Some(kept) = outcome
            .retained
            .iter()
            .find(|kept| kept.reason != OwnerHold::Running.reason())
        {
            let name = &entry.name;
            let reason = &kept.reason;
            notice(&format!(
                "notice: kept stale grant record {name} ({reason}); it does not block new spaces and the next grant retries it / 注意：保留過期的授權紀錄 {name}（{reason}）；它不會阻擋新的空間，下一次授權時會重試"
            ));
        }
    }
}

/// Whether the audit file already holds the first line of a removal of this record by
/// this owner, that is, whether an earlier attempt was interrupted after it.
#[cfg(target_os = "windows")]
fn begun(
    dir: &LedgerDir,
    action: &str,
    record: &str,
    owner: Option<OwnerIdentity>,
) -> Result<bool, WeftonError> {
    let bytes = match dir.read(GRANT_AUDIT) {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let pid = owner.map(|owner| owner.pid);
    let creation = owner.map(|owner| owner.creation);
    Ok(bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .any(|line| {
            line["action"] == action
                && line["record"] == record
                && line["ownerPid"] == serde_json::json!(pid)
                && line["ownerCreation"] == serde_json::json!(creation)
        }))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn remove_stale(_dir: &LedgerDir, _stale: Vec<StaleRecord>) {}

#[cfg(target_os = "windows")]
fn notice(line: &str) {
    wefton_foundation::eprintln_clean!("{line}");
    #[cfg(test)]
    NOTICES.with(|seen| seen.borrow_mut().push(line.to_owned()));
}

/// Appends one line to the grant audit file under the ledger lock. The file is replaced
/// atomically and keeps its newest lines within a fixed size.
#[cfg(target_os = "windows")]
pub(super) fn append_audit(
    dir: &LedgerDir,
    mut event: serde_json::Value,
) -> Result<(), WeftonError> {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    event["ts"] = serde_json::Value::from(seconds);
    let mut bytes = match dir.read(GRANT_AUDIT) {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let line = serde_json::to_vec(&event).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "durability_failed",
            "grant audit line could not be serialized",
        )
    })?;
    if bytes.len() + line.len() + 1 > MAX_AUDIT_BYTES {
        let keep_from = bytes.len().saturating_sub(MAX_AUDIT_BYTES / 2);
        let cut = bytes[keep_from..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |at| keep_from + at + 1);
        bytes.drain(..cut);
    }
    bytes.extend_from_slice(&line);
    bytes.push(b'\n');
    dir.replace(GRANT_AUDIT, &bytes)?;
    mirror_to_main_log(dir, &event);
    Ok(())
}

#[cfg(target_os = "windows")]
fn to_json_value(value: &serde_json::Value) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(hit) => JsonValue::Bool(*hit),
        serde_json::Value::Number(number) => JsonValue::Number(
            number
                .as_u64()
                .map(JsonNumber::from_u64)
                .or_else(|| number.as_i64().map(JsonNumber::from_i64))
                .or_else(|| number.as_f64().map(JsonNumber::Float))
                .unwrap_or(JsonNumber::Unsigned(0)),
        ),
        serde_json::Value::String(text) => JsonValue::String(text.clone()),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.iter().map(to_json_value).collect())
        }
        serde_json::Value::Object(fields) => JsonValue::Object(
            fields
                .iter()
                .map(|(key, field)| (key.clone(), to_json_value(field)))
                .collect(),
        ),
    }
}

/// Builds the main-log event for a stale-grant audit line, so removals and
/// clears survive the ledger-local file's size cap and carry the chain's
/// tamper evidence. The write itself stays with the caller: this crate must
/// not depend on the audit-log store (layer rule), so the application
/// registers `set_grant_audit_mirror` once at startup and the hook below
/// hands it every line `append_audit` writes.
#[cfg(target_os = "windows")]
pub(super) fn grant_audit_mirror_event(
    event: &serde_json::Value,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let action = event
        .get("action")
        .and_then(|action| action.as_str())
        .unwrap_or("grant.audit");
    wefton_state_ports::audit::sanitize_audit_event(
        "system:grants",
        action,
        &JsonValue::Null,
        &JsonValue::Null,
        &to_json_value(event),
        &held_value_registry(),
    )
}

/// Hands a stale-grant audit line to the application's main-log writer. The
/// local line is already durable when this runs; a mirror failure is
/// announced, never silent and never fatal. Without a registered writer the
/// local line is the only record.
#[cfg(target_os = "windows")]
type GrantAuditMirror =
    fn(&Path, &wefton_state_ports::audit::SanitizedAuditEvent) -> Result<(), WeftonError>;

#[cfg(target_os = "windows")]
static GRANT_AUDIT_MIRROR: std::sync::Mutex<Option<GrantAuditMirror>> = std::sync::Mutex::new(None);

/// Registers the application's writer for stale-grant audit lines (the main
/// hash-chained audit log). Called once at startup; a later call replaces
/// the writer.
#[cfg(target_os = "windows")]
pub fn set_grant_audit_mirror(
    mirror: fn(&Path, &wefton_state_ports::audit::SanitizedAuditEvent) -> Result<(), WeftonError>,
) {
    if let Ok(mut slot) = GRANT_AUDIT_MIRROR.lock() {
        *slot = Some(mirror);
    }
}

/// Tests only: forget the registered writer, so one test's hook never leaks
/// into another test in the same binary.
#[cfg(all(test, target_os = "windows"))]
pub fn clear_grant_audit_mirror() {
    if let Ok(mut slot) = GRANT_AUDIT_MIRROR.lock() {
        *slot = None;
    }
}

#[cfg(target_os = "windows")]
fn mirror_to_main_log(dir: &LedgerDir, event: &serde_json::Value) {
    let mirror = GRANT_AUDIT_MIRROR.lock().ok().and_then(|slot| *slot);
    let Some(mirror) = mirror else { return };
    let outcome =
        grant_audit_mirror_event(event).and_then(|sanitized| mirror(&dir.data_root, &sanitized));
    if outcome.is_err() {
        notice(
            "notice: the stale-grant audit line could not be mirrored to the main log; the local grant audit line is kept / 注意：過期授權稽核行無法鏡像至主紀錄；本機授權稽核行已保留",
        );
    }
}

/// What `clear_record` removed and what it could not confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearedGrant {
    pub record: String,
    pub profile: Option<String>,
    pub removed_aces: usize,
    /// Every recorded entry that was not confirmed removed or gone, with why; its grant
    /// may remain.
    pub not_reached: Vec<(PathBuf, String)>,
    /// `None` when the profile was not touched because the record is invalid or unreadable.
    pub profile_removed: Option<bool>,
    /// The record file was read but is damaged, so the entries and profile it applied are
    /// unknown and were not touched.
    pub record_damaged: bool,
    /// An earlier clear of this record was interrupted; this run finished it.
    pub resumed: bool,
}

#[cfg(target_os = "windows")]
fn clear_refused(reason: &str, english: String, chinese: String) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_owned(), JsonValue::String(reason.to_owned()));
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String(chinese.clone()),
    );
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("{english} / {chinese}"),
        &details,
        &held_value_registry(),
    )
}

/// The owner of a record that cannot be parsed in full, when its owner fields still read.
#[cfg(target_os = "windows")]
fn loose_owner(bytes: &[u8]) -> Option<OwnerIdentity> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let pid = u32::try_from(value.get("owner_pid")?.as_u64()?).ok()?;
    let creation = value.get("owner_creation")?.as_u64()?;
    (pid != 0 && creation != 0).then_some(OwnerIdentity { pid, creation })
}

/// The refusal for a record the owner rule keeps.
#[cfg(target_os = "windows")]
fn owner_refusal(name: &str, owner: OwnerIdentity, hold: OwnerHold) -> WeftonError {
    let pid = owner.pid;
    match hold {
        OwnerHold::Running => clear_refused(
            "grant_owner_running",
            format!(
                "grant record {name} belongs to a running wefton process (pid {pid}); end that session first, then run this command again"
            ),
            format!(
                "授權紀錄 {name} 屬於仍在執行的 wefton 程序（pid {pid}），請先結束該工作階段再重新執行此命令"
            ),
        ),
        OwnerHold::Unknown => clear_refused(
            "grant_owner_unknown",
            format!(
                "grant record {name} belongs to a process (pid {pid}) that this account cannot check, so it may still be running; run this command again after that process has exited, or from the account that started it"
            ),
            format!(
                "授權紀錄 {name} 屬於此帳戶無法檢查的程序（pid {pid}），它可能仍在執行；請在該程序結束後，或以啟動它的帳戶重新執行此命令"
            ),
        ),
    }
}

/// Removes one named grant record on request, under the same owner rule as every other
/// removal: a record whose owner process runs or cannot be checked is refused. For a valid
/// record, the exact entry it applied is removed from every object that can still be
/// opened by its recorded identity, and its profile is deleted; every entry that is not
/// confirmed removed or gone is reported, never searched for. For an invalid record every
/// entry is reported as not reached. One audit line is written before anything changes
/// and one, with the result, before the record is removed; a run after an interrupted one
/// does not repeat the first.
#[cfg(target_os = "windows")]
pub fn clear_record(data_root: &Path, record: &str) -> Result<ClearedGrant, WeftonError> {
    let missing = || {
        clear_refused(
            "grant_record_not_found",
            format!("no grant record named {record} in this data folder"),
            format!("此資料夾中沒有名為 {record} 的授權紀錄"),
        )
    };
    let dir = pinned_ledger_dir(data_root, false)?.ok_or_else(missing)?;
    let _lock = take_ledger_lock(&dir)?;
    let name = dir
        .names()?
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(record))
        .ok_or_else(missing)?;
    let bytes = dir.read(&name).map_err(|_| {
        clear_refused(
            "grant_record_unreadable",
            format!("grant record {name} cannot be read right now; nothing was changed; run this command again"),
            format!("授權紀錄 {name} 目前無法讀取；未做任何變更，請重新執行此命令"),
        )
    })?;
    let parsed = parse_ledger(&bytes).ok();
    let owner = parsed
        .as_ref()
        .map(|stored| stored.owner)
        .or_else(|| loose_owner(&bytes));
    if let Some(owner) = owner
        && let Some(hold) = owner_hold(&owner, OwnerRule::Exited)
    {
        return Err(owner_refusal(&name, owner, hold));
    }
    let mut cleared = ClearedGrant {
        record: name.clone(),
        profile: parsed.as_ref().map(|stored| stored.profile_name.clone()),
        removed_aces: 0,
        not_reached: Vec::new(),
        profile_removed: None,
        record_damaged: parsed.is_none(),
        resumed: begun(&dir, CLEAR_BEGIN, &name, owner)?,
    };
    if !cleared.resumed {
        append_audit(
            &dir,
            serde_json::json!({
                "action": CLEAR_BEGIN,
                "record": name,
                "profile": cleared.profile,
                "ownerPid": owner.map(|owner| owner.pid),
                "ownerCreation": owner.map(|owner| owner.creation),
                "entries": parsed.as_ref().map(|stored| stored.grants.len()),
            }),
        )?;
    }
    if let Some(stored) = &parsed {
        if validate_record(&dir, &name, stored).is_ok() {
            for grant in &stored.grants {
                match open_recorded(&dir, grant) {
                    Ok(Some(pinned)) => match win_impl::remove_exact_handle(
                        &pinned.leaf,
                        &stored.sid,
                        grant.mask,
                        grant.inherit_flags,
                    ) {
                        RemoveResult::Removed(count) => cleared.removed_aces += count,
                        RemoveResult::Absent => {}
                        RemoveResult::Failed(reason) => {
                            cleared.not_reached.push((grant.path.clone(), reason));
                        }
                    },
                    Ok(None) => {}
                    Err(reason) => cleared
                        .not_reached
                        .push((grant.path.clone(), reason.to_owned())),
                }
            }
            cleared.profile_removed = Some(platform_delete_profile(&stored.profile_name).is_ok());
        } else {
            for grant in &stored.grants {
                let reason = outside_cause(&dir, &grant.path).map_or("record_invalid", Cause::code);
                cleared
                    .not_reached
                    .push((grant.path.clone(), reason.to_owned()));
            }
        }
    }
    append_audit(
        &dir,
        serde_json::json!({
            "action": CLEARED,
            "record": name,
            "profile": cleared.profile,
            "ownerPid": owner.map(|owner| owner.pid),
            "ownerCreation": owner.map(|owner| owner.creation),
            "removedAces": cleared.removed_aces,
            "notReached": cleared
                .not_reached
                .iter()
                .map(|(path, reason)| serde_json::json!({"folder": shown(path), "reason": reason}))
                .collect::<Vec<_>>(),
            "profileRemoved": cleared.profile_removed,
            "recordDamaged": cleared.record_damaged,
            "resumed": cleared.resumed,
        }),
    )?;
    dir.remove(&name)?;
    Ok(cleared)
}

/// Grant records exist only on Windows.
#[cfg(not(target_os = "windows"))]
pub fn clear_record(_data_root: &Path, _record: &str) -> Result<ClearedGrant, WeftonError> {
    Err(refusal(
        ErrorCode::Unsupported,
        "unsupported",
        "grant records exist only on Windows",
    ))
}
