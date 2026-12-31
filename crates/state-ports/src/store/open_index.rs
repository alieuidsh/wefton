//! One index for every "what is OPEN" question.
//!
//! A project that runs for months collects one history row per turn in
//! several collections (`host-run-records`, `reply-settlements`,
//! `turn-intents`, ...). Answering "what is open" by scanning those
//! collections breaks at the scan cap: the cap counts finished rows too,
//! and past it no turn starts, no recovery runs, no notice is told.
//!
//! So every open question is answered from these rows only, which hold
//! no finished rows at all:
//! - one row per open item, id `open:<kind>:<message-len>:<message>:<id>`,
//!   written in the same commit as the row that opens it and deleted when
//!   it closes;
//! - one row per seat last-turn pointer, holding the newest turn seen (a
//!   cache, never scanned history), in its own small collection.
//!
//! A question about ONE thing (one message, one seat) reads its key:
//! one message's rows page out by id order, so rows of other messages
//! are never read, however many backlogs hold. Finished rows are never
//! read here and do no harm.
//!
//! Old stores have no index rows. No reader answers before the index of
//! its store is marked whole: the first reader walks the history page by
//! page until done, each page in its own short write, the place kept so a
//! crash goes on from there; a second reader joining in helps from the
//! saved place instead of answering "none". A store with no history is
//! marked whole at once and never walks. A read or write that fails while
//! walking is an error, never a guess from the old scans.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};

/// The one collection behind every open question. Project-scoped, like
/// the history it indexes; global stores never hold it. One row per open
/// item, id `open:<kind>:<message-len>:<message>:<member>`: the message
/// sits in the id, length-prefixed so no two messages share a prefix,
/// and one key's rows page out by key order without ever scanning the
/// rows of other keys. Nothing scans this collection whole.
pub const OPEN_COLLECTION: &str = "open-index";

/// One row per seat's newest recorded turn. Seats are few, so the
/// last-used seat reads them all; they live apart from the member rows
/// so no backlog can hide them.
pub const OPEN_SEATS: &str = "open-seats";

/// An unsettled production reply stage. Message: the staged message;
/// member: the stage row id.
pub const KIND_REPLY_STAGE: &str = "reply-stage";
/// A kept turn intent still waiting to be acted on. Message: the kept
/// message; member: the turn id.
pub const KIND_TURN_INTENT: &str = "turn-intent";
/// The newest recorded turn of one seat. Key: [`seat_key`].
pub const KIND_SEAT_LAST: &str = "seat-last";

/// One migration page: rows walked per reader call until done.
pub const MIGRATE_PAGE: usize = 256;
/// Matches kept per open question; open work for one key is small.
pub const OPEN_MATCHES: usize = 1024;
/// Seat rows scanned for a last-used seat. Seats are few; reaching this
/// degrades to no recorded turn rather than failing admission.
pub const OPEN_SCANNED: usize = 65_536;

/// Id of one open row. Length-prefixed, so the id of one message never
/// prefixes another's.
pub fn open_id(kind: &str, message: &str, member: &str) -> String {
    format!("open:{kind}:{}:{message}:{member}", message.len(),)
}

/// The seat-last key for one (agent, runtime, account). Length-prefixed
/// so no separator can collide; account "" is the unlabeled seat.
pub fn seat_key(agent: &str, runtime: &str, account: &str) -> String {
    format!(
        "{}:{}{}:{}{}:{}",
        agent.len(),
        agent,
        runtime.len(),
        runtime,
        account.len(),
        account
    )
}

/// Id of one seat's last-turn row, in [`OPEN_SEATS`].
pub fn seat_id(agent: &str, runtime: &str, account: &str) -> String {
    format!(
        "open:{}:{}",
        KIND_SEAT_LAST,
        seat_key(agent, runtime, account)
    )
}

/// The open rows of one kind naming one message, e.g. all unsettled
/// stages of one message. Pages by id order from the message's prefix
/// and stops at its end: rows of other messages are never read, however
/// many backlogs hold. At most `cap` rows; more open work than that for
/// one message answers with the first page, like the bounded scan did.
pub fn page_open_for(
    store: &dyn StorePort,
    kind: &str,
    message: &str,
    cap: usize,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let prefix = format!("open:{kind}:{}:{message}:", message.len());
    let mut out = Vec::new();
    let mut after = prefix.clone();
    loop {
        let page = store.list_page(OPEN_COLLECTION, &after, MIGRATE_PAGE)?;
        if page.is_empty() {
            break;
        }
        let mut ended = page.len() < MIGRATE_PAGE;
        for row in &page {
            after = row.id.clone();
            if !row.id.starts_with(&prefix) {
                ended = true;
                break;
            }
            if out.len() >= cap {
                ended = true;
                break;
            }
            out.push(row.clone());
        }
        if ended {
            break;
        }
    }
    Ok(out)
}

/// Insert change for one open row, to join the commit that opens it.
pub fn insert_change(
    kind: &str,
    message: &str,
    member: &str,
    fields: BTreeMap<String, JsonValue>,
) -> AuditedChange {
    let mut fields = fields;
    fields.insert("kind".into(), JsonValue::String(kind.into()));
    AuditedChange::Insert {
        collection: OPEN_COLLECTION.into(),
        record: InsertRecord {
            id: open_id(kind, message, member),
            fields,
        },
    }
}

/// The same row through plain writes, for stores without batch commits.
/// Insert first, then the row it indexes: a crash between leaves a
/// dangling open row, which readers skip and heal, never missed work.
pub fn insert_if_absent(
    store: &dyn StorePort,
    kind: &str,
    message: &str,
    member: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let id = open_id(kind, message, member);
    if store.get(OPEN_COLLECTION, &id)?.is_some() {
        return Ok(());
    }
    let mut fields = fields;
    fields.insert("kind".into(), JsonValue::String(kind.into()));
    match store.insert(
        OPEN_COLLECTION,
        &InsertRecord {
            id: id.clone(),
            fields,
        },
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

/// Commit one row together with its open row: one batch holding both,
/// so a reader never sees the row without its index entry whatever the
/// order of ids. Every writer of an open row uses this, after its own
/// checks, so a refused write still writes nothing at all. A store
/// without batch commits takes the open row first and then the row, one
/// plain write each: a crash between leaves a dangling open row, which
/// readers skip (its target is missing) and never heal; the reverse
/// order could hide the row on a walked store. A clash on the row
/// itself comes back as Conflict for the caller to converge on a
/// re-read; a clash on a surviving open row alone (a delete crashed
/// before its cleanup, or a walk paged the row first) adopts it and
/// lands the row alone under it.
pub fn commit_row_with_open(
    store: &dyn StorePort,
    collection: &str,
    record: &InsertRecord,
    kind: &str,
    message: &str,
    member: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let changes = [
        AuditedChange::Insert {
            collection: collection.into(),
            record: record.clone(),
        },
        insert_change(kind, message, member, fields.clone()),
    ];
    match store.commit_batch(&changes) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Unsupported => {
            insert_if_absent(store, kind, message, member, fields)?;
            store.insert(collection, record).map(|_| ())
        }
        Err(error) if error.code == ErrorCode::Conflict => {
            if store.get(collection, &record.id)?.is_some() {
                return Err(error);
            }
            insert_if_absent(store, kind, message, member, fields)?;
            store.insert(collection, record).map(|_| ())
        }
        Err(error) => Err(error),
    }
}

/// Close of one open row by its id, after the commit that closed it.
/// Missing rows are done; a lost version race reports conflict for the
/// caller to rebuild. Readers call this on rows whose target is gone,
/// settled, or foreign, so a row left behind heals itself away.
pub fn remove_open_by_id(store: &dyn StorePort, id: &str) -> Result<(), WeftonError> {
    let version = store.get(OPEN_COLLECTION, id)?.map(|row| row.version);
    if version.is_none() {
        return Ok(());
    }
    store
        .delete(OPEN_COLLECTION, id, version)
        .map(|_| ())
        .or_else(|error| {
            if error.code == ErrorCode::Conflict && store.get(OPEN_COLLECTION, id)?.is_none() {
                Ok(())
            } else {
                Err(error)
            }
        })
}

/// Best-effort close that never fails its caller, for heals on the read
/// path: a row that survives is tried again on the next read.
pub fn heal_open_by_id(store: &dyn StorePort, id: &str) {
    let _ = remove_open_by_id(store, id);
}

/// Ensure many member rows at once, for one migration page: one lookup
/// for what's there, one batch for what's missing, plain writes when the
/// batch fails or the store has no batch. A clash means another reader
/// filed the row first and is fine; the first real error wins, and the
/// cursor stays unsaved, so the next read walks the same page again
/// instead of losing unindexed work.
pub fn ensure_member_rows(
    store: &dyn StorePort,
    items: &[(&str, &str, &str, BTreeMap<String, JsonValue>)],
) -> Result<(), WeftonError> {
    if items.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = items
        .iter()
        .map(|(kind, message, member, _)| open_id(kind, message, member))
        .collect();
    let want: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let have_rows = store.list_ids(OPEN_COLLECTION, &want)?;
    let have: std::collections::HashSet<&str> =
        have_rows.iter().map(|row| row.id.as_str()).collect();
    let missing: Vec<AuditedChange> = items
        .iter()
        .zip(ids.iter())
        .filter(|(_, id)| !have.contains(id.as_str()))
        .map(|((kind, message, member, fields), _)| {
            insert_change(kind, message, member, fields.clone())
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if store.commit_batch(&missing).is_ok() {
        return Ok(());
    }
    for (kind, message, member, fields) in items {
        insert_if_absent(store, kind, message, member, fields.clone())?;
    }
    Ok(())
}

/// Whether (`at`, `row`) is newer than what the seat-last row holds.
/// String order: `at` is one clock's stamp, as the old scan compared it.
pub fn seat_last_is_stale(existing: Option<&StoredRecord>, at: &str, row: &str) -> bool {
    let Some(held) = existing else {
        return true;
    };
    let held_at = match held.fields.get("at") {
        Some(JsonValue::String(at)) => at.as_str(),
        _ => "",
    };
    let held_row = match held.fields.get("turnRowId") {
        Some(JsonValue::String(row)) => row.as_str(),
        _ => "",
    };
    (at, row) > (held_at, held_row)
}

/// Insert-or-replace changes for one seat's last-turn pointer, or none
/// when the row already holds this turn or a newer one. Joins the
/// commit that records the turn; on a commit conflict the caller
/// rebuilds from a fresh read.
pub fn seat_last_changes(
    store: &dyn StorePort,
    agent: &str,
    runtime: &str,
    account: &str,
    at: &str,
    row_id: &str,
    tokens_model: Option<&str>,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let id = seat_id(agent, runtime, account);
    let existing = store.get(OPEN_SEATS, &id)?;
    if !seat_last_is_stale(existing.as_ref(), at, row_id) {
        return Ok(Vec::new());
    }
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String(KIND_SEAT_LAST.into())),
        ("agentId".into(), JsonValue::String(agent.into())),
        ("runtimeId".into(), JsonValue::String(runtime.into())),
        ("accountLabel".into(), JsonValue::String(account.into())),
        ("at".into(), JsonValue::String(at.into())),
        ("turnRowId".into(), JsonValue::String(row_id.into())),
        (
            "tokensModel".into(),
            tokens_model.map_or(JsonValue::Null, |model| JsonValue::String(model.into())),
        ),
    ]);
    Ok(vec![match existing {
        Some(mut held) => {
            held.fields = fields;
            AuditedChange::Replace {
                collection: OPEN_SEATS.into(),
                record: held,
            }
        }
        None => AuditedChange::Insert {
            collection: OPEN_SEATS.into(),
            record: InsertRecord { id, fields },
        },
    }])
}

/// One folded seat candidate from a migration page: the page's newest
/// turn for one seat.
pub struct SeatCandidate {
    pub agent: String,
    pub runtime: String,
    pub account: String,
    pub at: String,
    pub row: String,
    pub model: Option<String>,
}

/// Move seat-last pointers forward for one folded page: one lookup for
/// the current pointers, one batch for the moves, plain writes when the
/// store has no batch. A clash means another reader moved a pointer
/// first: the page is read again and recomputed, newest wins with the
/// same order the old scan used. The first real error wins, and the
/// cursor stays unsaved, so the next read walks the same page again.
pub fn advance_seat_last(
    store: &dyn StorePort,
    folded: &[SeatCandidate],
) -> Result<(), WeftonError> {
    if folded.is_empty() {
        return Ok(());
    }
    for _ in 0..MAX_WALK_CONFLICT_RETRIES {
        let ids: Vec<String> = folded
            .iter()
            .map(|seat| seat_id(&seat.agent, &seat.runtime, &seat.account))
            .collect();
        let want: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let have_rows = store.list_ids(OPEN_SEATS, &want)?;
        let have: BTreeMap<&str, &StoredRecord> =
            have_rows.iter().map(|row| (row.id.as_str(), row)).collect();
        let mut changes = Vec::new();
        for (seat, id) in folded.iter().zip(ids.iter()) {
            let existing = have.get(id.as_str()).copied();
            if !seat_last_is_stale(existing, &seat.at, &seat.row) {
                continue;
            }
            let fields = BTreeMap::from([
                ("kind".into(), JsonValue::String(KIND_SEAT_LAST.into())),
                ("agentId".into(), JsonValue::String(seat.agent.clone())),
                ("runtimeId".into(), JsonValue::String(seat.runtime.clone())),
                (
                    "accountLabel".into(),
                    JsonValue::String(seat.account.clone()),
                ),
                ("at".into(), JsonValue::String(seat.at.clone())),
                ("turnRowId".into(), JsonValue::String(seat.row.clone())),
                (
                    "tokensModel".into(),
                    seat.model
                        .as_ref()
                        .map_or(JsonValue::Null, |model| JsonValue::String(model.clone())),
                ),
            ]);
            changes.push(match existing {
                Some(held) => {
                    let mut next = (*held).clone();
                    next.fields = fields;
                    AuditedChange::Replace {
                        collection: OPEN_SEATS.into(),
                        record: next,
                    }
                }
                None => AuditedChange::Insert {
                    collection: OPEN_SEATS.into(),
                    record: InsertRecord {
                        id: id.clone(),
                        fields,
                    },
                },
            });
        }
        if changes.is_empty() {
            return Ok(());
        }
        match store.commit_batch(&changes) {
            Ok(_) => return Ok(()),
            Err(error) if error.code == ErrorCode::Conflict => continue,
            Err(error) if error.code == ErrorCode::Unsupported => {
                return apply_changes_strict(store, &changes);
            }
            Err(error) => return Err(error),
        }
    }
    Err(WeftonError {
        code: ErrorCode::Conflict,
        message: "seat pointers move under this walk; run the read again / 席位指標正在被另一個讀取移動，請重試讀取".into(),
        details: BTreeMap::from([(
            "next".into(),
            JsonValue::String("run the read again; the walk resumes from its saved place".into()),
        )]),
    })
}

fn migration_id(kind: &str) -> String {
    format!("open:migration:{kind}")
}

/// Whether the history walk for `kind` already ran once.
pub fn migration_done(store: &dyn StorePort, kind: &str) -> Result<bool, WeftonError> {
    Ok(store
        .get(OPEN_COLLECTION, &migration_id(kind))?
        .is_some_and(|row| row.fields.get("done") == Some(&JsonValue::Bool(true))))
}

/// Walk races (another reader walking the same store) one walk absorbs
/// before it asks its caller to run the read again.
pub const MAX_WALK_CONFLICT_RETRIES: u32 = 8;

/// A walk past this many pages says one plain line about what it is
/// doing: about two seconds in at the measured page cost (13-35 ms a
/// page on a disk store), so a first read on a big old store does not
/// look hung. A clock is not available in this layer; pages are the
/// walk's own progress unit.
pub const WALK_ANNOUNCE_AFTER_PAGES: usize = 64;

/// Walk the history of an OLD store to the end BEFORE the caller
/// answers: page by page from the saved place, each page indexed first
/// and only then the cursor saved past it, so a death between walks the
/// same page again instead of losing unindexed work. The walk runs ONCE:
/// when it reaches the end it is marked done for good, and a done walk
/// is never run again. Rows written after that carry their own open row
/// in the same commit as the row itself, so no read after done depends
/// on the order of ids. A second reader joining in helps from the saved
/// place; it never answers "none" from a half-built index. A store with
/// no history is marked whole at once. Stores that cannot page mark the
/// walk done: their index comes from the writers alone. A read or write
/// that fails while walking is an error with its reason and a way on,
/// never a guess from the old scans, except a store that refuses writes
/// (a dry-run preview): [`is_read_only_refusal`] names that error so
/// callers can answer from the bounded scan instead, which needs no
/// write.
pub fn ensure_whole(
    store: &dyn StorePort,
    kind: &str,
    collection: &str,
    index: impl Fn(&[StoredRecord]) -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    ensure_whole_announced(
        store,
        kind,
        collection,
        index,
        WALK_ANNOUNCE_AFTER_PAGES,
        &mut |pages| {
            wefton_foundation::eprintln_clean!(
                "wefton: indexing old {collection} rows for {kind} ({pages} pages so far); readers wait until it is done"
            )
        },
    )
}

/// [`ensure_whole`] with the slow-walk line handed to the caller: exactly
/// one call, only when the walk completes more than `announce_after`
/// pages.
pub fn ensure_whole_announced(
    store: &dyn StorePort,
    kind: &str,
    collection: &str,
    index: impl Fn(&[StoredRecord]) -> Result<(), WeftonError>,
    announce_after: usize,
    announce: &mut dyn FnMut(usize),
) -> Result<(), WeftonError> {
    let mut pages = 0usize;
    let mut announced = false;
    let mut conflicts = 0u32;
    loop {
        let marker = store
            .get(OPEN_COLLECTION, &migration_id(kind))
            .map_err(|cause| walk_error(kind, collection, "reading its marker", &cause))?;
        // Done is done for good: rows written after the walk carry
        // their own open row in the same commit, so no read after this
        // depends on the order of ids.
        if marker
            .as_ref()
            .is_some_and(|row| row.fields.get("done") == Some(&JsonValue::Bool(true)))
        {
            return Ok(());
        }
        let cursor = match marker.as_ref().and_then(|row| row.fields.get("cursor")) {
            Some(JsonValue::String(cursor)) => cursor.clone(),
            _ => String::new(),
        };
        let page = match store.list_page(collection, &cursor, MIGRATE_PAGE) {
            Ok(page) => page,
            Err(error) if error.code == ErrorCode::Unsupported => {
                save_cursor(store, kind, &cursor, true)
                    .map_err(|cause| walk_error(kind, collection, "saving its place", &cause))?;
                return Ok(());
            }
            Err(error) => {
                return Err(walk_error(
                    kind,
                    collection,
                    "reading a history page",
                    &error,
                ));
            }
        };
        let done = page.len() < MIGRATE_PAGE;
        if page.is_empty() && cursor.is_empty() {
            // Whole at birth: no history at all, nothing to walk.
            save_cursor(store, kind, "", true)
                .map_err(|cause| walk_error(kind, collection, "saving its place", &cause))?;
            return Ok(());
        }
        match index(&page) {
            Ok(()) => {}
            Err(error)
                if error.code == ErrorCode::Conflict && conflicts < MAX_WALK_CONFLICT_RETRIES =>
            {
                conflicts += 1;
                continue;
            }
            Err(error) => return Err(walk_error(kind, collection, "indexing a page", &error)),
        }
        let next = page.last().map_or(cursor, |row| row.id.clone());
        match save_cursor(store, kind, &next, done) {
            Ok(()) => conflicts = 0,
            Err(error)
                if error.code == ErrorCode::Conflict && conflicts < MAX_WALK_CONFLICT_RETRIES =>
            {
                // The page is indexed; only the place was lost to another
                // reader. The next pass walks the same page again.
                conflicts += 1;
                continue;
            }
            Err(error) => return Err(walk_error(kind, collection, "saving its place", &error)),
        }
        pages += 1;
        if !announced && pages > announce_after {
            announced = true;
            announce(pages);
        }
        if done {
            return Ok(());
        }
    }
}

/// Whether the walk failed only because the store refuses writes (a
/// dry-run preview): reads there fall back to the bounded scan, which
/// needs no write. Every other walk failure stays an error, never a
/// guess from the old scans.
pub fn is_read_only_refusal(error: &WeftonError) -> bool {
    error.code == ErrorCode::Forbidden
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == DRY_RUN_READ_ONLY_REASON)
}

/// The refusal reason a read-only store puts on its write errors, kept
/// next to the walk so the fallback matches exactly one cause.
pub const DRY_RUN_READ_ONLY_REASON: &str = "dry_run_read_only";

/// A walk failure: what was walked, where it stopped, why, and the way
/// on. The place stays where the last indexed page ended, so the next
/// read continues instead of starting over. The cause's own reason rides
/// along, so a read-only store is told apart from a real failure.
fn walk_error(kind: &str, collection: &str, phase: &str, cause: &WeftonError) -> WeftonError {
    let mut details = BTreeMap::from([
        ("kind".into(), JsonValue::String(kind.into())),
        ("collection".into(), JsonValue::String(collection.into())),
        ("phase".into(), JsonValue::String(phase.into())),
        ("cause".into(), JsonValue::String(cause.message.clone())),
        (
            "next".into(),
            JsonValue::String("run the read again; the walk resumes from its saved place".into()),
        ),
    ]);
    if let Some(reason) = cause.details.get("reason") {
        details.insert("reason".into(), reason.clone());
    }
    WeftonError {
        code: cause.code,
        message: format!(
            "open-index walk of {collection} for {kind} failed while {phase}: {}. Run the read again; the walk continues where it stopped / 為 {kind} 建立 {collection} 開啟索引時失敗（{phase}）：{}，請重試讀取，系統會從上次停下的地方繼續",
            cause.message, cause.message,
        ),
        details,
    }
}

/// Apply index changes outside a batch, one plain write each. An insert
/// clash is already-there; a replace clash (another reader moved the row)
/// comes back as Conflict for the walk to retry; the first real error wins.
pub fn apply_changes_strict(
    store: &dyn StorePort,
    changes: &[AuditedChange],
) -> Result<(), WeftonError> {
    for change in changes {
        match change {
            AuditedChange::Insert { collection, record } => {
                match store.insert(collection, record) {
                    Ok(_) => {}
                    Err(error) if error.code == ErrorCode::Conflict => {}
                    Err(error) => return Err(error),
                }
            }
            AuditedChange::Replace { collection, record } => {
                let id = record.id.clone();
                let version = record.version;
                let next = record.clone();
                store.update(collection, &id, Some(version), &mut |row| {
                    *row = next.clone();
                    Ok(Some(row.clone()))
                })?;
            }
            AuditedChange::Delete { .. } | AuditedChange::Fence { .. } => {
                return Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message:
                        "open-index walk cannot apply this change / 開啟索引遍歷無法套用此變更"
                            .into(),
                    details: BTreeMap::new(),
                });
            }
        }
    }
    Ok(())
}

/// Apply index changes outside a batch, one plain write each. True when
/// every change landed or was already there; false asks the caller to
/// rebuild from a fresh read (a lost race) or to stop (a real error is
/// indistinguishable here, so callers retry a bounded few times).
pub fn apply_changes_best_effort(store: &dyn StorePort, changes: &[AuditedChange]) -> bool {
    apply_changes_strict(store, changes).is_ok()
}

fn save_cursor(
    store: &dyn StorePort,
    kind: &str,
    cursor: &str,
    done: bool,
) -> Result<(), WeftonError> {
    let id = migration_id(kind);
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String("migration".into())),
        ("cursor".into(), JsonValue::String(cursor.into())),
        ("done".into(), JsonValue::Bool(done)),
    ]);
    let mut lost: Option<WeftonError> = None;
    for _ in 0..3 {
        match store.get(OPEN_COLLECTION, &id)? {
            Some(held) => {
                // Nothing new below the saved place: leave it, so a read
                // on a walked store writes nothing at all.
                if held.fields.get("cursor") == Some(&JsonValue::String(cursor.into()))
                    && held.fields.get("done") == Some(&JsonValue::Bool(done))
                {
                    return Ok(());
                }
                match store.update(OPEN_COLLECTION, &id, Some(held.version), &mut |row| {
                    row.fields = fields.clone();
                    Ok(None)
                }) {
                    Ok(_) => return Ok(()),
                    Err(error) if error.code == ErrorCode::Conflict => lost = Some(error),
                    Err(error) => return Err(error),
                }
            }
            None => match store.insert(
                OPEN_COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: fields.clone(),
                },
            ) {
                Ok(_) => return Ok(()),
                Err(error) if error.code == ErrorCode::Conflict => lost = Some(error),
                Err(error) => return Err(error),
            },
        }
    }
    // Another reader saved its own place first; the walk retries from a
    // fresh read instead of claiming a place it never saved.
    Err(lost.unwrap_or_else(|| WeftonError {
        code: ErrorCode::Conflict,
        message: "open-index walk loses its place to another reader; run the read again / 開啟索引遍歷的進度被另一個讀取佔用，請重試讀取".into(),
        details: BTreeMap::from([(
            "next".into(),
            JsonValue::String("run the read again; the walk resumes from its saved place".into()),
        )]),
    }))
}
