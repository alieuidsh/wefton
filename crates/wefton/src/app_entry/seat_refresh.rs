//! Where a seat stands is decided before a writer starts. The worker seat
//! works in its own clone; when everything it committed is on main (also when
//! main holds it as other commits), or the tasks it was for are closed,
//! cancelled or given to someone else, the seat starts the new task at the
//! current main, and that commit is the task's base. A seat that still holds
//! work of an open task is not given another one. Nothing uncommitted and no
//! commit that is not on main is thrown away: it is kept and named.
//! 席位停在哪裡在指派任務時決定。Linux 寫入席位使用自己的複本；當它提交的內容都
//! 已在 main（main 以其他提交收下也算），或那些任務已關閉、取消或改派，新任務就
//! 從目前的 main 開始，該提交即任務基準。仍握有未結任務成果的席位不再接新任務。
//! 未提交的檔案與不在 main 上的提交一律保留並列名。

use crate::project_main::{SeatState, read_seat, seat_activity_cause};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::agents::try_session_lock;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_messages::task_lifecycle::WriterRebase;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

mod recovery {
    //! Durable identity of a seat publication, independent of the project command.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::filesystem::{EntryIdentity, FilesystemBoundary};
    use wefton_state_ports::store::{Bounded, InsertRecord, StatePorts, StorePort, StoredRecord};

    const OPERATIONS: &str = "seat-refresh-operations";
    const RECEIPTS: &str = "seat-refresh-receipts";

    fn checkpoint(point: &str) {
        #[cfg(debug_assertions)]
        if std::env::var("WEFTON_TEST_SEAT_REFRESH_INTERRUPT").as_deref() == Ok(point) {
            std::process::exit(99);
        }
        let _ = point;
    }

    fn error(message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("{message} / 席位復原時發生錯誤，請檢查席位與資料夾"),
            details: Default::default(),
        }
    }

    fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
        match row.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value),
            _ => None,
        }
    }

    fn identity(value: &EntryIdentity) -> String {
        let (sign, age) = match value.birth_time.duration_since(std::time::UNIX_EPOCH) {
            Ok(age) => ('+', age),
            Err(error) => ('-', error.duration()),
        };
        format!(
            "{} {} {sign}{} {}",
            value.device,
            value.inode,
            age.as_secs(),
            age.subsec_nanos()
        )
    }

    /// Names are derived only from a randomly allocated operation id. An existing
    /// name that has no operation is never scanned, claimed, or removed.
    pub(super) struct Operation {
        pub row: StoredRecord,
    }

    impl Operation {
        pub fn begin(
            machine: &dyn StorePort,
            project: &str,
            agent: &str,
            id: &str,
            missing: bool,
        ) -> Result<Self, WeftonError> {
            let mut fields: std::collections::BTreeMap<String, JsonValue> = [
                ("project", project.to_owned()),
                ("seat", agent.to_owned()),
                ("neighbour", format!(".new-{id}")),
                ("state", "making".to_owned()),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), JsonValue::String(value)))
            .collect();
            fields.insert("wasMissing".into(), JsonValue::Bool(missing));
            let row = machine
                .insert(
                    OPERATIONS,
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )?
                .value;
            Ok(Self { row })
        }

        pub fn neighbour(&self) -> Result<&str, WeftonError> {
            if !self.row.id.starts_with("seatrefresh_")
                || wefton_foundation::core_ids::validate_id(&self.row.id).is_err()
            {
                return Err(error("invalid seat operation id"));
            }
            let value = text(&self.row, "neighbour")
                .ok_or_else(|| error("seat operation has no neighbour"))?;
            if value != format!(".new-{}", self.row.id) {
                return Err(error("invalid seat operation neighbour"));
            }
            Ok(value)
        }

        pub fn update(
            &mut self,
            machine: &dyn StorePort,
            key: &str,
            value: &str,
        ) -> Result<(), WeftonError> {
            self.row = machine
                .update(
                    OPERATIONS,
                    &self.row.id,
                    Some(self.row.version),
                    &mut |row| {
                        row.fields
                            .insert(key.into(), JsonValue::String(value.into()));
                        Ok(Some(row.clone()))
                    },
                )?
                .value;
            Ok(())
        }

        pub fn ready(
            &mut self,
            machine: &dyn StorePort,
            fresh: &EntryIdentity,
            old: Option<&EntryIdentity>,
            keep_old: bool,
        ) -> Result<(), WeftonError> {
            let fresh = identity(fresh);
            let old = old.map(identity);
            self.row = machine
                .update(
                    OPERATIONS,
                    &self.row.id,
                    Some(self.row.version),
                    &mut |row| {
                        row.fields
                            .insert("freshIdentity".into(), JsonValue::String(fresh.clone()));
                        if let Some(old) = &old {
                            row.fields
                                .insert("oldIdentity".into(), JsonValue::String(old.clone()));
                            row.fields.insert(
                                "oldDisposition".into(),
                                JsonValue::String(if keep_old { "keep" } else { "replace" }.into()),
                            );
                        }
                        Ok(Some(row.clone()))
                    },
                )?
                .value;
            Ok(())
        }
    }

    pub(super) fn missing_was_uncommitted(
        store: &dyn StorePort,
        op: &Operation,
    ) -> Result<bool, WeftonError> {
        Ok(
            matches!(op.row.fields.get("wasMissing"), Some(JsonValue::Bool(true)))
                && store.get(RECEIPTS, &op.row.id)?.is_none(),
        )
    }

    pub(super) fn has_live_old_kept(seat: &Path, operations: &[Operation]) -> bool {
        let Some(parent) = seat.parent() else {
            return false;
        };
        operations.iter().any(|op| {
            valid_old_kept_name(op)
                .ok()
                .flatten()
                .is_some_and(|name| parent.join(name).symlink_metadata().is_ok())
        })
    }

    pub(super) fn needs_recovery(op: &Operation) -> bool {
        !matches!(text(&op.row, "state"), Some("settled" | "collision"))
    }

    pub(super) fn needs_completion(
        store: &dyn StorePort,
        op: &Operation,
    ) -> Result<bool, WeftonError> {
        Ok(
            matches!(text(&op.row, "state"), Some("settled" | "collision"))
                && store.get(RECEIPTS, &op.row.id)?.is_none(),
        )
    }

    fn valid_old_kept_name(op: &Operation) -> Result<Option<String>, WeftonError> {
        match text(&op.row, "oldKept") {
            Some(name)
                if name.starts_with(&format!(".old-{}-", op.row.id))
                    && !name.contains(['/', '\\']) =>
            {
                Ok(Some(name.to_owned()))
            }
            Some(_) => Err(error("invalid old seat destination")),
            None => Ok(None),
        }
    }

    fn valid_kept_name(leaf: &str, op: &Operation, name: &str) -> bool {
        !name.contains(['/', '\\'])
            && (name == format!(".kept-{leaf}")
                || name.starts_with(&format!(".kept-{}-", op.row.id))
                || name.starts_with(&format!(".old-{}-", op.row.id)))
    }

    fn kept_path(
        parent: &Path,
        leaf: &str,
        op: &Operation,
    ) -> Result<Option<PathBuf>, WeftonError> {
        match text(&op.row, "kept") {
            Some(name) if valid_kept_name(leaf, op, name) => Ok(Some(parent.join(name))),
            Some(_) => Err(error("invalid seat recovery destination")),
            None => Ok(None),
        }
    }

    /// Return the kept path only if the entry still exists on disk with the
    /// expected identity. A removed or replaced entry settles without error.
    fn kept_path_if_present(
        boundary: &dyn FilesystemBoundary,
        parent: &Path,
        leaf: &str,
        op: &Operation,
    ) -> Result<Option<PathBuf>, WeftonError> {
        let Some(path) = kept_path(parent, leaf, op)? else {
            return Ok(None);
        };
        let Some(name) = path.file_name() else {
            return Ok(None);
        };
        let actual = boundary.stat(Path::new(name))?;
        let expected = text(&op.row, "keptIdentity");
        let present = match (actual, expected) {
            (Some(actual), Some(want)) => identity(&actual) == want,
            (Some(_), None) => true,
            (None, _) => false,
        };
        Ok(present.then_some(path))
    }

    fn parent_missing_under_worktrees(parent: &Path) -> bool {
        if !parent
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return false;
        }
        parent
            .parent()
            .filter(|dir| dir.file_name() == Some(std::ffi::OsStr::new("worktrees")))
            .is_some_and(|dir| {
                dir.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    && std::fs::read_dir(dir).is_ok()
            })
    }

    pub(super) fn retry_notices(
        store: &dyn StorePort,
        root: &Arc<dyn StatePorts>,
        project: &str,
        agent: &str,
        seat: &Path,
        operations: &[Operation],
        now: std::time::SystemTime,
    ) -> Result<(), WeftonError> {
        let parent = seat.parent().ok_or_else(|| error("seat has no parent"))?;
        let leaf = seat
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| error("seat has no valid name"))?;
        let boundary = if parent.symlink_metadata().is_ok() {
            Some(wefton_host_state::fs_boundary::create_filesystem_boundary(parent)?.boundary)
        } else {
            None
        };
        for op in operations {
            if text(&op.row, "state") == Some("settled")
                && store.get(RECEIPTS, &op.row.id)?.is_some()
            {
                let kept = match &boundary {
                    Some(boundary) => kept_path_if_present(boundary.as_ref(), parent, leaf, op)?,
                    None => None,
                };
                complete(store, root, project, agent, op, kept.as_deref(), now)?;
            }
        }
        Ok(())
    }

    pub(super) fn pending(
        machine: &dyn StorePort,
        project: &str,
        agent: &str,
    ) -> Result<Vec<Operation>, WeftonError> {
        match machine.list_bounded(
            OPERATIONS,
            &|row| text(row, "project") == Some(project) && text(row, "seat") == Some(agent),
            128,
            1_048_576,
        )? {
            Bounded::Complete(rows) => rows
                .into_iter()
                .map(|row| {
                    let operation = Operation { row };
                    operation.neighbour()?;
                    if !matches!(
                        text(&operation.row, "state"),
                        Some("making" | "exchanged" | "settled" | "collision")
                    ) || !matches!(
                        operation.row.fields.get("wasMissing"),
                        Some(JsonValue::Bool(_))
                    ) {
                        return Err(error("invalid seat operation record"));
                    }
                    Ok(operation)
                })
                .collect(),
            Bounded::Exceeded { .. } => Err(error("too many seat recovery records")),
        }
    }

    fn occupied(parent: &Path, name: &Path) -> Result<bool, WeftonError> {
        match parent.join(name).symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(error("cannot inspect seat parent")),
        }
    }

    /// Move through an identity-checked open handle and never replace a neighbour.
    fn move_owned(
        boundary: &dyn FilesystemBoundary,
        source: &Path,
        destination: &Path,
        id: &EntryIdentity,
    ) -> Result<(), WeftonError> {
        let mut entry = boundary.acquire_owned(source, id, "seat-refresh")?;
        let mut dest = boundary.new_child_destination(destination)?;
        entry.rename(dest.as_mut())?;
        boundary.sync_directory(Path::new(""))
    }

    /// Move `source` into the single per-seat slot `dest_name`, replacing an
    /// older directory at `dest_name` by the same rule as base `.replaced-<name>`.
    fn move_replacing_single(
        machine: &dyn StorePort,
        boundary: &dyn FilesystemBoundary,
        parent: &Path,
        op: &mut Operation,
        source: &Path,
        source_id: &EntryIdentity,
        (dest_name, field_name): (&str, &str),
    ) -> Result<PathBuf, WeftonError> {
        if dest_name.is_empty()
            || dest_name == "."
            || dest_name == ".."
            || dest_name.contains(['/', '\\'])
        {
            return Err(error("invalid seat recovery destination"));
        }
        let actual = identity(source_id);
        let destination = Path::new(dest_name);
        op.update(machine, "keptIdentity", &actual)?;
        op.update(machine, field_name, dest_name)?;
        if let Some(existing) = boundary.stat(destination)? {
            if existing.kind != wefton_state_ports::filesystem::EntryKind::Directory {
                return Err(error(
                    "cannot replace non-directory seat recovery destination",
                ));
            }
            if identity(&existing) == actual {
                return Err(error("seat recovery destination matches source"));
            }
            // As the base does for `.replaced-<name>`: an old clone holds links
            // (build output, package folders); they are removed, never followed.
            std::fs::remove_dir_all(parent.join(destination))
                .map_err(|_| error("cannot remove the older seat copy"))?;
        }
        move_owned(boundary, source, destination, source_id)?;
        Ok(destination.into())
    }

    /// Move a dirty or unlanded old seat to its own preserved `.kept-<op>-<n>`
    /// copy so later interrupted leftovers never overwrite it.
    fn keep_old_work(
        machine: &dyn StorePort,
        boundary: &dyn FilesystemBoundary,
        parent: &Path,
        op: &mut Operation,
        source: &Path,
        source_id: &EntryIdentity,
    ) -> Result<PathBuf, WeftonError> {
        let actual = identity(source_id);
        op.update(machine, "keptIdentity", &actual)?;
        for index in 0..128 {
            let name = format!(".kept-{}-{index}", op.row.id);
            let destination = Path::new(&name);
            if occupied(parent, destination)? {
                continue;
            }
            op.update(machine, "kept", &name)?;
            match move_owned(boundary, source, destination, source_id) {
                Ok(()) => return Ok(destination.into()),
                Err(e) => {
                    if boundary
                        .stat(destination)
                        .ok()
                        .flatten()
                        .is_some_and(|found| identity(&found) == actual)
                    {
                        return Err(e);
                    }
                    if occupied(parent, destination)? {
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        Err(error("no available seat recovery name"))
    }

    /// The project receipt and inbox notice commit together. The machine record is
    /// cleared only after that commit, so a failed outer command can retry safely.
    fn complete(
        store: &dyn StorePort,
        root: &Arc<dyn StatePorts>,
        project: &str,
        agent: &str,
        op: &Operation,
        kept: Option<&Path>,
        now: std::time::SystemTime,
    ) -> Result<(), WeftonError> {
        use wefton_state_ports::leader_inbox::{Notice, enqueue_payload, tell};
        use wefton_state_ports::store::AuditedChange;
        let unchanged = || WeftonError {
            code: ErrorCode::Conflict,
            message: "seat recovery notice is unchanged".into(),
            details: [(
                "reason".into(),
                JsonValue::String("seat_notice_unchanged".into()),
            )]
            .into(),
        };
        let result = tell(store, || {
            let existing = store.get(RECEIPTS, &op.row.id)?;
            let state = existing.as_ref().and_then(|row| text(row, "notice"));
            if matches!(state, Some("sent" | "none")) {
                return Err(unchanged());
            }
            if existing.is_some() && state != Some("pending") {
                return Err(error("invalid seat recovery receipt"));
            }
            let notice = if let Some(path) = kept {
                let path = path.display();
                enqueue_payload(
                    store,
                    project,
                    Notice {
                        id: op.row.id.clone(),
                        kind: "seat_refresh_kept".into(),
                        agent: agent.into(),
                        text: format!(
                            "A seat refresh left a copy at {path}; it has been kept. / 席位更新留下的複本已保留於 {path}。"
                        ),
                        at_ms: now
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                            .min(u128::from(u64::MAX)) as u64,
                    },
                )?
            } else {
                None
            };
            let next = if kept.is_none() {
                "none"
            } else if notice.is_some() {
                "sent"
            } else {
                "pending"
            };
            if existing.is_some() && next == "pending" {
                return Err(unchanged());
            }
            let mut changes = Vec::new();
            match existing {
                Some(mut row) => {
                    row.fields
                        .insert("notice".into(), JsonValue::String(next.into()));
                    changes.push(AuditedChange::Replace {
                        collection: RECEIPTS.into(),
                        record: row,
                    });
                }
                None => changes.push(AuditedChange::Insert {
                    collection: RECEIPTS.into(),
                    record: InsertRecord {
                        id: op.row.id.clone(),
                        fields: [
                            ("seat".into(), JsonValue::String(agent.into())),
                            ("notice".into(), JsonValue::String(next.into())),
                        ]
                        .into(),
                    },
                }),
            }
            if let Some(notice) = notice {
                changes.push(notice);
            }
            Ok(changes)
        });
        if let Err(error) = result
            && error.details.get("reason")
                != Some(&JsonValue::String("seat_notice_unchanged".into()))
        {
            return Err(error);
        }
        let state = store
            .get(RECEIPTS, &op.row.id)?
            .and_then(|row| text(&row, "notice").map(str::to_owned));
        if matches!(state.as_deref(), Some("sent" | "none")) {
            let root = Arc::clone(root);
            let id = op.row.id.clone();
            store.after_commit(Box::new(move || {
                checkpoint("receipt");
                let _ = root.machine_store().delete(OPERATIONS, &id, None);
            }));
        }
        Ok(())
    }

    /// Resolve a recorded operation while the seat lifecycle lock is held.
    /// What exists on disk decides; no branch fails permanently on a removed
    /// folder or mismatched leftover identity.
    pub(super) fn recover(
        store: &dyn StorePort,
        root: &Arc<dyn StatePorts>,
        project: &str,
        agent: &str,
        seat: &Path,
        now: std::time::SystemTime,
    ) -> Result<Vec<(String, PathBuf)>, WeftonError> {
        let machine = root.machine_store();
        let parent = seat.parent().ok_or_else(|| error("seat has no parent"))?;
        let leaf = seat.file_name().ok_or_else(|| error("seat has no name"))?;
        let leaf_str = leaf
            .to_str()
            .ok_or_else(|| error("seat has no valid name"))?;
        let operations = pending(machine, project, agent)?;
        if operations.is_empty() {
            return Ok(Vec::new());
        }
        let root_path = crate::project_main::seat_data_root(root.as_ref(), project, seat)?;
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root_path)?;
        pin.check()?;
        if parent_missing_under_worktrees(parent) {
            for mut op in operations {
                if text(&op.row, "state") != Some("settled")
                    && text(&op.row, "state") != Some("collision")
                {
                    op.update(machine, "state", "settled")?;
                }
                complete(store, root, project, agent, &op, None, now)?;
            }
            return Ok(Vec::new());
        }
        let mut retained = Vec::new();
        let boundary = wefton_host_state::fs_boundary::create_filesystem_boundary(parent)?.boundary;
        let replaced_name = format!(".replaced-{leaf_str}");
        let leftover_name = format!(".kept-{leaf_str}");
        let matches_id = |actual: &Option<EntryIdentity>, want: Option<&str>| {
            actual
                .as_ref()
                .zip(want)
                .is_some_and(|(a, w)| identity(a) == w)
        };
        for mut op in operations {
            if text(&op.row, "state") == Some("collision") {
                complete(store, root, project, agent, &op, None, now)?;
                continue;
            }
            if text(&op.row, "state") == Some("settled") {
                let kept = kept_path_if_present(boundary.as_ref(), parent, leaf_str, &op)?;
                if let Some(path) = &kept {
                    retained.push((op.row.id.clone(), path.clone()));
                }
                complete(store, root, project, agent, &op, kept.as_deref(), now)?;
                continue;
            }
            let seat_id = boundary.stat(Path::new(leaf))?;
            let neigh_name = PathBuf::from(op.neighbour()?);
            let neigh_id = boundary.stat(&neigh_name)?;
            let old_kept_name = valid_old_kept_name(&op)?;
            let old_kept_id = match &old_kept_name {
                Some(name) => boundary.stat(Path::new(name))?,
                None => None,
            };
            let fresh_want = text(&op.row, "freshIdentity").map(str::to_owned);
            let old_want = text(&op.row, "oldIdentity").map(str::to_owned);
            let created_want = text(&op.row, "createdIdentity").map(str::to_owned);
            let old_disp = text(&op.row, "oldDisposition").map(str::to_owned);
            let dispose_old = |op: &mut Operation, source: &Path, source_id: &EntryIdentity| {
                if old_disp.as_deref() == Some("replace") {
                    move_replacing_single(
                        machine,
                        boundary.as_ref(),
                        parent,
                        op,
                        source,
                        source_id,
                        (&replaced_name, "replaced"),
                    )?;
                    Ok(None)
                } else {
                    keep_old_work(machine, boundary.as_ref(), parent, op, source, source_id)
                        .map(Some)
                }
            };
            let keep_leftover = |op: &mut Operation, source: &Path, source_id: &EntryIdentity| {
                move_replacing_single(
                    machine,
                    boundary.as_ref(),
                    parent,
                    op,
                    source,
                    source_id,
                    (&leftover_name, "kept"),
                )
                .map(Some)
            };
            let kept = if matches_id(&seat_id, fresh_want.as_deref()) {
                if let Some(nid) = neigh_id.as_ref() {
                    if matches_id(&neigh_id, old_want.as_deref()) {
                        dispose_old(&mut op, &neigh_name, nid)?
                    } else if old_want.is_none()
                        && (matches_id(&neigh_id, created_want.as_deref())
                            || matches_id(&neigh_id, fresh_want.as_deref()))
                    {
                        keep_leftover(&mut op, &neigh_name, nid)?
                    } else {
                        None
                    }
                } else if let (Some(ok_name), Some(ok_id)) = (&old_kept_name, &old_kept_id)
                    && matches_id(&old_kept_id, old_want.as_deref())
                {
                    dispose_old(&mut op, Path::new(ok_name), ok_id)?
                } else {
                    kept_path_if_present(boundary.as_ref(), parent, leaf_str, &op)?
                }
            } else if seat_id.is_some() {
                if let Some(nid) = neigh_id.as_ref() {
                    if matches_id(&neigh_id, fresh_want.as_deref())
                        || matches_id(&neigh_id, created_want.as_deref())
                    {
                        keep_leftover(&mut op, &neigh_name, nid)?
                    } else if matches_id(&neigh_id, old_want.as_deref()) {
                        dispose_old(&mut op, &neigh_name, nid)?
                    } else {
                        None
                    }
                } else {
                    kept_path_if_present(boundary.as_ref(), parent, leaf_str, &op)?
                }
            } else if let Some(nid) = neigh_id.as_ref()
                && matches_id(&neigh_id, fresh_want.as_deref())
            {
                move_owned(boundary.as_ref(), &neigh_name, Path::new(leaf), nid)?;
                if let (Some(ok_name), Some(ok_id)) = (&old_kept_name, &old_kept_id)
                    && matches_id(&old_kept_id, old_want.as_deref())
                {
                    dispose_old(&mut op, Path::new(ok_name), ok_id)?
                } else {
                    None
                }
            } else if let Some(nid) = neigh_id.as_ref()
                && matches_id(&neigh_id, old_want.as_deref())
            {
                dispose_old(&mut op, &neigh_name, nid)?
            } else if let Some(nid) = neigh_id.as_ref()
                && matches_id(&neigh_id, created_want.as_deref())
            {
                let kept = keep_leftover(&mut op, &neigh_name, nid)?;
                if let (Some(ok_name), Some(ok_id)) = (&old_kept_name, &old_kept_id)
                    && matches_id(&old_kept_id, old_want.as_deref())
                {
                    move_owned(
                        boundary.as_ref(),
                        Path::new(ok_name),
                        Path::new(leaf),
                        ok_id,
                    )?;
                }
                kept
            } else if let (Some(ok_name), Some(ok_id)) = (&old_kept_name, &old_kept_id)
                && matches_id(&old_kept_id, old_want.as_deref())
            {
                move_owned(
                    boundary.as_ref(),
                    Path::new(ok_name),
                    Path::new(leaf),
                    ok_id,
                )?;
                None
            } else {
                kept_path_if_present(boundary.as_ref(), parent, leaf_str, &op)?
            };
            let kept = kept.map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    parent.join(path)
                }
            });
            op.update(machine, "state", "settled")?;
            if let Some(path) = &kept {
                retained.push((op.row.id.clone(), path.clone()));
                checkpoint("retained");
            }
            complete(store, root, project, agent, &op, kept.as_deref(), now)?;
        }
        Ok(retained)
    }

    /// A copy is recorded before its directory is created. The held entry is
    /// checked again at publication; an interrupted copy is never removed.
    pub(super) struct Work {
        operation: Operation,
        boundary: Box<dyn FilesystemBoundary>,
        entry: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        pin: wefton_storage::st_must_exist::DataDirPin,
        parent: PathBuf,
        initial: Option<EntryIdentity>,
    }

    impl Work {
        pub fn begin(
            root: &Arc<dyn StatePorts>,
            project: &str,
            agent: &str,
            seat: &Path,
            missing: bool,
        ) -> Result<Self, WeftonError> {
            let root_path = crate::project_main::seat_data_root(root.as_ref(), project, seat)?;
            let pin = wefton_storage::st_must_exist::pin_data_dir(&root_path)?;
            let parent = seat
                .parent()
                .ok_or_else(|| error("seat has no parent"))?
                .to_path_buf();
            pin.create_below(&parent)?;
            let boundary =
                wefton_host_state::fs_boundary::create_filesystem_boundary(&parent)?.boundary;
            let leaf = Path::new(seat.file_name().ok_or_else(|| error("seat has no name"))?);
            let initial = boundary.stat(leaf)?;
            if initial.is_none() != missing {
                return Err(error("seat changed before making a copy"));
            }
            let machine = root.machine_store();
            for _ in 0..128 {
                let id = wefton_foundation::core_ids::new_id("seatrefresh")?;
                let id = wefton_foundation::core_ids::opaque_id_text(&id);
                let neighbour = parent.join(format!(".new-{id}"));
                match neighbour.symlink_metadata() {
                    Ok(_) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(error("cannot inspect seat parent")),
                }
                let mut operation = Operation::begin(machine, project, agent, id, missing)?;
                checkpoint("recorded");
                let entry = match boundary
                    .create_private_directory(Path::new(operation.neighbour()?))
                {
                    Ok(entry) => entry,
                    Err(e)
                        if e.details.get("reason") == Some(&JsonValue::String("EEXIST".into())) =>
                    {
                        operation.update(machine, "state", "collision")?;
                        machine.delete(
                            OPERATIONS,
                            &operation.row.id,
                            Some(operation.row.version),
                        )?;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                boundary.sync_directory(Path::new(""))?;
                operation.update(machine, "createdIdentity", &identity(&entry.identity()))?;
                checkpoint("making");
                return Ok(Self {
                    operation,
                    boundary,
                    entry,
                    pin,
                    parent,
                    initial,
                });
            }
            Err(error("no available seat refresh name"))
        }

        pub fn path(&self) -> Result<PathBuf, WeftonError> {
            Ok(self.parent.join(self.operation.neighbour()?))
        }

        /// Flush the copy through directory handles; filenames need not be UTF-8.
        #[cfg(target_os = "linux")]
        fn sync_copy(&self) -> Result<(), WeftonError> {
            use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, fsync, open, openat};
            let parent = open(
                &self.parent,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| error("cannot open seat parent"))?;
            let parent_stat = fstat(&parent).map_err(|_| error("cannot identify seat parent"))?;
            let parent_id = self.boundary.identity();
            if parent_stat.st_dev != parent_id.device || parent_stat.st_ino != parent_id.inode {
                return Err(error("seat parent changed identity"));
            }
            let root = openat(
                &parent,
                self.operation.neighbour()?,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| error("cannot open seat copy"))?;
            let root_stat = fstat(&root).map_err(|_| error("cannot identify seat copy"))?;
            let root_id = self.entry.identity();
            if root_stat.st_dev != root_id.device || root_stat.st_ino != root_id.inode {
                return Err(error("seat copy changed identity"));
            }
            let mut stack = vec![Dir::new(root).map_err(|_| error("cannot list seat copy"))?];
            let started = std::time::Instant::now();
            let mut entries_left = 100_000usize;
            let mut names_left = 16 * 1024 * 1024usize;
            while let Some(dir) = stack.last_mut() {
                if started.elapsed() >= std::time::Duration::from_secs(120) {
                    return Err(error("seat copy durability check timed out"));
                }
                let Some(item) = dir.read() else {
                    fsync(dir.fd().map_err(|_| error("cannot sync seat directory"))?)
                        .map_err(|_| error("cannot sync seat directory"))?;
                    stack.pop();
                    continue;
                };
                let item = item.map_err(|_| error("cannot list seat copy"))?;
                let name = item.file_name();
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                entries_left = entries_left
                    .checked_sub(1)
                    .ok_or_else(|| error("seat copy durability check exceeded its limit"))?;
                names_left = names_left
                    .checked_sub(name.to_bytes().len())
                    .ok_or_else(|| error("seat copy durability check exceeded its limit"))?;
                let parent_fd = dir
                    .fd()
                    .map_err(|_| error("cannot identify seat directory"))?;
                let probe = openat(
                    parent_fd,
                    name,
                    OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| error("seat copy entry disappeared"))?;
                let before = fstat(&probe).map_err(|_| error("cannot identify seat copy entry"))?;
                if before.st_dev != root_stat.st_dev {
                    return Err(error("seat copy crosses a filesystem boundary"));
                }
                let kind = FileType::from_raw_mode(before.st_mode);
                if kind == FileType::Symlink {
                    continue;
                }
                let mut flags =
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
                if kind == FileType::Directory {
                    flags |= OFlags::DIRECTORY;
                } else if kind != FileType::RegularFile {
                    return Err(error("unsupported entry in seat copy"));
                }
                let opened = openat(parent_fd, name, flags, Mode::empty())
                    .map_err(|_| error("cannot open seat copy entry"))?;
                let actual =
                    fstat(&opened).map_err(|_| error("cannot identify seat copy entry"))?;
                if actual.st_dev != before.st_dev
                    || actual.st_ino != before.st_ino
                    || FileType::from_raw_mode(actual.st_mode) != kind
                {
                    return Err(error("seat copy entry changed identity"));
                }
                if kind == FileType::Directory {
                    if stack.len() >= 128 {
                        return Err(error("seat copy durability check exceeded its limit"));
                    }
                    stack.push(Dir::new(opened).map_err(|_| error("cannot list seat copy"))?);
                } else {
                    fsync(&opened).map_err(|_| error("cannot sync seat copy entry"))?;
                }
            }
            self.pin.check()?;
            if self
                .boundary
                .stat(Path::new(self.operation.neighbour()?))?
                .as_ref()
                != Some(&root_id)
            {
                return Err(error("seat copy changed during durability check"));
            }
            Ok(())
        }

        /// Flush the completed clone before publishing it. The bounded walk
        /// never follows links and syncs children before their directories.
        #[cfg(windows)]
        fn sync_copy(&self) -> Result<(), WeftonError> {
            use wefton_state_ports::filesystem::ListedKind;
            const MAX_ENTRIES: usize = 100_000;
            const MAX_NAME_BYTES: usize = 16 * 1024 * 1024;
            const MAX_DEPTH: usize = 128;
            let started = std::time::Instant::now();
            let mut entries_left = MAX_ENTRIES;
            let mut names_left = MAX_NAME_BYTES;
            let mut stack = vec![(PathBuf::from(self.operation.neighbour()?), 0usize, false)];
            while let Some((path, depth, finish)) = stack.pop() {
                if started.elapsed() >= std::time::Duration::from_secs(120) {
                    return Err(error("seat copy durability check timed out"));
                }
                if finish {
                    self.boundary.sync_directory(&path)?;
                    continue;
                }
                if depth > MAX_DEPTH || entries_left == 0 || names_left == 0 {
                    return Err(error("seat copy durability check exceeded its limit"));
                }
                let entries =
                    self.boundary
                        .list_entries_bounded(&path, entries_left, names_left)?;
                stack.push((path.clone(), depth, true));
                for item in entries {
                    entries_left = entries_left
                        .checked_sub(1)
                        .ok_or_else(|| error("seat copy durability check exceeded its limit"))?;
                    names_left = names_left
                        .checked_sub(item.name.as_os_str().as_encoded_bytes().len())
                        .ok_or_else(|| error("seat copy durability check exceeded its limit"))?;
                    let mut parts = item.name.components();
                    if !matches!(parts.next(), Some(std::path::Component::Normal(_)))
                        || parts.next().is_some()
                    {
                        return Err(error("invalid entry in seat copy"));
                    }
                    let child = path.join(item.name);
                    match item.kind {
                        ListedKind::Directory => stack.push((child, depth + 1, false)),
                        ListedKind::File => {
                            let id = self
                                .boundary
                                .stat(&child)?
                                .ok_or_else(|| error("seat copy entry disappeared"))?;
                            self.boundary
                                .acquire_owned(&child, &id, "seat-refresh-sync")?
                                .sync()?;
                        }
                        ListedKind::Symlink => {}
                        ListedKind::Other => return Err(error("unsupported entry in seat copy")),
                    }
                }
            }
            self.pin.check()?;
            if self
                .boundary
                .stat(Path::new(self.operation.neighbour()?))?
                .as_ref()
                != Some(&self.entry.identity())
            {
                return Err(error("seat copy changed during durability check"));
            }
            Ok(())
        }

        pub fn publish(
            mut self,
            root: &Arc<dyn StatePorts>,
            seat: &Path,
            keep_old: bool,
            before: &dyn Fn() -> Result<(), WeftonError>,
        ) -> Result<String, WeftonError> {
            self.sync_copy()?;
            let machine = root.machine_store();
            let leaf = Path::new(seat.file_name().ok_or_else(|| error("seat has no name"))?);
            let fresh_name = PathBuf::from(self.operation.neighbour()?);
            let fresh_id = self.entry.identity();
            let old_id = self.boundary.stat(leaf)?;
            if old_id != self.initial {
                return Err(error("seat changed before publication"));
            }
            self.operation
                .ready(machine, &fresh_id, old_id.as_ref(), keep_old)?;
            checkpoint("prepared");
            before()?;
            self.pin.check()?;
            self.boundary.validate_for_launch()?;
            if self.boundary.stat(&fresh_name)?.as_ref() != Some(&fresh_id) {
                return Err(error("new seat changed identity"));
            }
            match old_id {
                None => {
                    let mut destination = self.boundary.new_child_destination(leaf)?;
                    self.entry.rename(destination.as_mut())?;
                }
                Some(old) => self.exchange(machine, leaf, &fresh_name, &fresh_id, &old)?,
            }
            checkpoint("exchanged");
            self.boundary.sync_directory(Path::new(""))?;
            self.operation.update(machine, "state", "exchanged")?;
            Ok(self.operation.row.id.clone())
        }

        #[cfg(target_os = "linux")]
        fn exchange(
            &mut self,
            _machine: &dyn StorePort,
            leaf: &Path,
            fresh: &Path,
            fresh_id: &EntryIdentity,
            old_id: &EntryIdentity,
        ) -> Result<(), WeftonError> {
            use rustix::fs::{
                AtFlags, Mode, OFlags, RenameFlags, fstat, open, openat, renameat_with, statat,
            };
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let parent = open(
                &self.parent,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| error("cannot open seat parent"))?;
            let held = fstat(&parent).map_err(|_| error("cannot identify seat parent"))?;
            let bound = self.boundary.identity();
            if held.st_dev != bound.device || held.st_ino != bound.inode {
                return Err(error("seat parent changed identity"));
            }
            let old = openat(&parent, leaf, flags, Mode::empty())
                .map_err(|_| error("cannot open old seat"))?;
            let new = openat(&parent, fresh, flags, Mode::empty())
                .map_err(|_| error("cannot open new seat"))?;
            let a = fstat(&old).map_err(|_| error("cannot identify old seat"))?;
            let b = fstat(&new).map_err(|_| error("cannot identify new seat"))?;
            if a.st_dev != old_id.device
                || a.st_ino != old_id.inode
                || b.st_dev != fresh_id.device
                || b.st_ino != fresh_id.inode
            {
                return Err(error("seat changed before exchange"));
            }
            self.pin.check()?;
            let named_old = statat(&parent, leaf, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| error("old seat changed before exchange"))?;
            let named_new = statat(&parent, fresh, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| error("new seat changed before exchange"))?;
            if named_old.st_dev != a.st_dev
                || named_old.st_ino != a.st_ino
                || named_new.st_dev != b.st_dev
                || named_new.st_ino != b.st_ino
            {
                return Err(error("seat changed before exchange"));
            }
            renameat_with(&parent, leaf, &parent, fresh, RenameFlags::EXCHANGE)
                .map_err(|_| error("seat exchange failed"))?;
            Ok(())
        }

        #[cfg(windows)]
        fn exchange(
            &mut self,
            machine: &dyn StorePort,
            leaf: &Path,
            fresh: &Path,
            _fresh_id: &EntryIdentity,
            old: &EntryIdentity,
        ) -> Result<(), WeftonError> {
            for index in 0..128 {
                let name = format!(".old-{}-{index}", self.operation.row.id);
                let path = Path::new(&name);
                if occupied(&self.parent, path)? {
                    continue;
                }
                self.operation.update(machine, "oldKept", &name)?;
                match move_owned(self.boundary.as_ref(), leaf, path, old) {
                    Ok(()) => {
                        let mut destination = self.boundary.new_child_destination(leaf)?;
                        let _ = fresh;
                        self.entry.rename(destination.as_mut())?;
                        return Ok(());
                    }
                    Err(e) => {
                        if self
                            .boundary
                            .stat(path)
                            .ok()
                            .flatten()
                            .is_some_and(|found| identity(&found) == identity(old))
                        {
                            return Err(e);
                        }
                        if occupied(&self.parent, path)? {
                            continue;
                        }
                        return Err(e);
                    }
                }
            }
            Err(error("no available old seat name"))
        }
    }
}

const OLD: &str = "refs/wefton/old";

fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn environment(extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into();
    #[cfg(target_os = "linux")]
    env.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
    env.extend(
        extra
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    env
}

/// The same question with the reason it could not be answered.
fn read(folder: &Path, args: &[&str], whose: &GitRepo) -> Result<String, String> {
    let command = || format!("git {}", args.join(" "));
    let env = environment(&[]);
    let out = wefton_process::host_git::host_git(folder, args.iter().copied(), &env, whose)
        .map_err(|error| format!("the sandbox could not start: {}: {error}", command()))?
        .run_output(folder)
        .map_err(|error| format!("{}: {error}", command()))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let first = said.lines().find(|line| !line.trim().is_empty());
    let first = first.unwrap_or("no message").trim();
    // Git speaks for itself; anything else came from the sandbox around it.
    // There is no other way to run git in a folder an agent wrote.
    if first.starts_with("fatal:") || first.starts_with("error:") {
        Err(format!("{}: {first}", command()))
    } else {
        Err(format!(
            "the sandbox could not start: {}: {first}",
            command()
        ))
    }
}

/// Git through the one confined function: a command in a folder of the data
/// root runs in a sandbox. `None` means it could not be answered.
fn git(
    folder: &Path,
    args: &[&str],
    extra: &[(&str, &str)],
    whose: &GitRepo,
) -> Option<(i32, String)> {
    let words = args.iter().copied().map(str::to_owned).collect::<Vec<_>>();
    let out = wefton_process::worktree_git::run_git_output(
        folder,
        &words,
        &environment(extra),
        None,
        whose,
    )
    .ok()?;
    Some((
        out.exit_code,
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    ))
}

fn said(folder: &Path, args: &[&str], whose: &GitRepo) -> Option<String> {
    git(folder, args, &[], whose)
        .filter(|(code, _)| *code == 0)
        .map(|(_, out)| out)
}

/// Environment of the two commands that move objects between local folders.
const LOCAL: [(&str, &str); 4] = [
    ("GIT_DIR", ".git"),
    ("GIT_WORK_TREE", "."),
    ("GIT_ALLOW_PROTOCOL", "file"),
    ("GIT_ATTR_NOSYSTEM", "1"),
];

/// A clone of `main` made and checked beside the seat.
#[cfg(test)]
fn fresh_copy(repo: &Path, seat: &Path, branch: &str, main: &str) -> Option<PathBuf> {
    let parent = seat.parent()?;
    let fresh = tempfile::Builder::new()
        .prefix(".new-seat-")
        .tempdir_in(parent)
        .ok()?
        .keep();
    fill_copy(repo, &fresh, branch, main)?;
    Some(fresh)
}

fn fill_copy(repo: &Path, fresh: &Path, branch: &str, main: &str) -> Option<()> {
    // Empty now and no agent has had it.
    let _filling = wefton_process::host_git::filling(fresh).ok()?;
    let format = match main.len() {
        40 => "--object-format=sha1",
        64 => "--object-format=sha256",
        _ => return None,
    };
    let source = repo.to_str()?;
    let fresh_made = GitRepo::wefton_made();
    let steps: [&[&str]; 3] = [
        &["init", "--quiet", "--template=", format],
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--",
            source,
            main,
        ],
        &["checkout", "--quiet", "-b", branch, main],
    ];
    for step in steps {
        git(fresh, step, &LOCAL, &fresh_made).filter(|(code, _)| *code == 0)?;
    }
    git(fresh, &["rev-parse", "HEAD"], &LOCAL, &fresh_made)
        .filter(|(code, out)| *code == 0 && out == main)?;
    Some(())
}

/// Whether anything the old seat committed is missing from `main`: asked in the
/// fresh copy, which gets the old commits for the question only. A commit main
/// holds as another commit, or whose files main holds as they are, is there.
fn unlanded(fresh: &Path, seat: &Path, main: &str) -> Option<bool> {
    let source = seat.to_str()?;
    let fresh_made = GitRepo::wefton_made();
    git(
        fresh,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--",
            source,
            &format!("HEAD:{OLD}"),
        ],
        &LOCAL,
        &fresh_made,
    )
    .filter(|(code, _)| *code == 0)?;
    let answer = || -> Option<bool> {
        let ask =
            |args: &[&str]| git(fresh, args, &LOCAL, &fresh_made).filter(|(code, _)| *code == 0);
        if !ask(&["cherry", main, OLD])?
            .1
            .lines()
            .any(|line| line.starts_with('+'))
        {
            return Some(false);
        }
        let from = ask(&["merge-base", main, OLD])?.1;
        let files = ask(&["diff", "--name-only", "--no-renames", &from, OLD])?.1;
        let mut words = vec!["diff", "--quiet", main, OLD, "--"];
        words.extend(files.lines());
        match git(fresh, &words, &LOCAL, &fresh_made)? {
            (0, _) => Some(false),
            (1, _) => Some(true),
            _ => None,
        }
    }();
    let _ = git(fresh, &["update-ref", "-d", OLD], &LOCAL, &fresh_made);
    answer
}

/// The seat's open tasks other than the one being assigned.
fn held_tasks(
    store: &dyn StorePort,
    agent: &str,
    task: Option<&str>,
) -> Result<Vec<String>, WeftonError> {
    let found = store.list_bounded(
        "tasks",
        &|row| {
            field(row, "assignee") == Some(agent)
                && Some(row.id.as_str()) != task
                && !matches!(
                    field(row, "state"),
                    Some("DONE" | "CANCELLED" | "FAILED" | "PENDING")
                )
                // An integrated task can start a new join/restack while
                // retaining the old batch id. Its current work is still held.
                && (field(row, "integratedBatch").is_none()
                    || field(row, "state") == Some("IN_PROGRESS"))
        },
        1024,
        1_048_576,
    )?;
    match found {
        wefton_state_ports::store::Bounded::Complete(rows) => {
            Ok(rows.into_iter().map(|row| row.id).collect())
        }
        wefton_state_ports::store::Bounded::Exceeded { .. } => Err(refused(
            agent,
            "has too many tasks to inspect",
            "有過多任務待檢查",
        )),
    }
}

fn missing_seat_work(store: &dyn StorePort, agent: &str) -> Result<Vec<String>, WeftonError> {
    let rows = store.list_bounded(
        "tasks",
        &|row| {
            if matches!(field(row, "state"), Some("DONE" | "CANCELLED" | "FAILED"))
                || field(row, "integratedBatch").is_some()
            {
                return false;
            }
            let report = field(row, "reportedBy") == Some(agent)
                && row.fields.contains_key("reportRevision");
            let transfer = wefton_state_ports::reminders::pending_handover(&row.fields)
                .is_some_and(|handover| handover.from == agent);
            report
                || transfer
                || (field(row, "assignee") == Some(agent)
                    && field(row, "state") == Some("REPORTED"))
        },
        1024,
        1_048_576,
    )?;
    match rows {
        wefton_state_ports::store::Bounded::Complete(rows) => {
            Ok(rows.into_iter().map(|row| row.id).collect())
        }
        wefton_state_ports::store::Bounded::Exceeded { .. } => Err(refused(
            agent,
            "has too many tasks to inspect",
            "有過多任務待檢查",
        )),
    }
}

fn missing_work_refusal(name: &str, id: &str) -> WeftonError {
    let mut error = refused(
        name,
        &format!("has recorded work for task {id}"),
        &format!("有任務 {id} 的記錄成果"),
    );
    error
        .details
        .insert("missingSeatTask".into(), JsonValue::String(id.into()));
    error
}

fn refused(name: &str, why: &str, why_zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "seat {name} {why}; wait until that work is promoted or its task is closed, or assign another seat / 席位 {name} {why_zh}；請等該成果提升或任務關閉，或改派其他席位 (reason=seat_holds_work)"
        ),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("seat_holds_work".into()),
        )]),
    }
}

/// When another worker's seat holds commits of this task, they are fetched into
/// `seat` under a name of their own. Nothing of the seat's own is changed.
fn bring_earlier(
    store: &dyn StorePort,
    task_id: &str,
    agent_id: &str,
    seat: &Path,
    repo: &Path,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Option<String> {
    let task = store.get("tasks", task_id).ok()??;
    let old = field(&task, "assignee").filter(|old| *old != agent_id)?;
    let old = store.get("agents", old).ok()??;
    let from = Path::new(field(&old, "worktree")?);
    if !from.join(".git").is_dir() {
        return None;
    }
    let short: String = task_id
        .trim_start_matches("task_")
        .chars()
        .take(12)
        .collect();
    fetch_earlier(seat, from, &short, repo, verified)
}

// gitrepo-reviewed: fetch_earlier
fn fetch_earlier(
    seat: &Path,
    from: &Path,
    short: &str,
    repo: &Path,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Option<String> {
    let name = format!("refs/wefton/earlier/{short}");
    let source = from.to_str()?;
    let whose = GitRepo::seat_record_or_legacy(seat, verified, repo);
    git(
        seat,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            source,
            &format!("+HEAD:{name}"),
        ],
        &LOCAL,
        &whose,
    )
    .filter(|(code, _)| *code == 0)?;
    Some(name)
}

/// Git could not tell where the seat stands: nothing there is touched.
fn unreadable(name: &str, seat: &Path, cause: &str) -> WeftonError {
    let folder = seat.display();
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "seat {name}: cannot prepare its folder {folder} ({cause}); restore access or wait for any active turn / 席位 {name}：無法準備資料夾 {folder}（{cause}）；請恢復存取或等待回合結束"
        ),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("seat_unreadable".into()),
        )]),
    }
}

/// The task is about to be assigned to `agent_id`.
pub fn stand(
    store: &dyn StorePort,
    root: &Arc<dyn StatePorts>,
    clock: &Arc<dyn ClockPort>,
    project: &str,
    agent_id: &str,
    task: Option<&str>,
) -> Result<(), WeftonError> {
    stand_inner(store, root, clock, project, agent_id, (task, None), None).map(drop)
}

pub fn stand_for_repair_return(
    store: &dyn StorePort,
    root: &Arc<dyn StatePorts>,
    clock: &Arc<dyn ClockPort>,
    project: &str,
    agent_id: &str,
    task: &str,
    tip: &str,
) -> Result<(), WeftonError> {
    stand_inner(
        store,
        root,
        clock,
        project,
        agent_id,
        (Some(task), Some(tip)),
        None,
    )
    .map(drop)
}

pub fn stand_locked(
    store: &dyn StorePort,
    root: &Arc<dyn StatePorts>,
    clock: &Arc<dyn ClockPort>,
    project: &str,
    agent_id: &str,
    task: Option<&str>,
    check_lock: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<Option<WriterRebase>, WeftonError> {
    stand_inner(
        store,
        root,
        clock,
        project,
        agent_id,
        (task, None),
        Some(check_lock),
    )
}

// gitrepo-reviewed: stand_inner
fn stand_inner(
    store: &dyn StorePort,
    root: &Arc<dyn StatePorts>,
    clock: &Arc<dyn ClockPort>,
    project: &str,
    agent_id: &str,
    (task, repair_tip): (Option<&str>, Option<&str>),
    existing_lock: Option<&dyn Fn() -> Result<(), WeftonError>>,
) -> Result<Option<WriterRebase>, WeftonError> {
    let task_row = task.map(|id| store.get("tasks", id)).transpose()?.flatten();
    let repair_tip = repair_tip.or_else(|| {
        task_row
            .as_ref()
            .and_then(|row| wefton_feature_ports::review_freshness::repair_return_tip(&row.fields))
    });
    let no_repair_seat = || {
        refused(
            agent_id,
            "has no writing worktree for this repair",
            "沒有可重工的工作樹",
        )
    };
    let Some(agent) = store.get("agents", agent_id)? else {
        return repair_tip.map_or(Ok(None), |_| Err(no_repair_seat()));
    };
    let (Some(name), Some(base), Some(worktree)) = (
        field(&agent, "name"),
        field(&agent, "base"),
        field(&agent, "worktree"),
    ) else {
        return repair_tip.map_or(Ok(None), |_| Err(no_repair_seat()));
    };
    let seat = Path::new(worktree);
    if !matches!(field(&agent, "role"), Some("worker" | "engineer"))
        || !crate::project_main::managed_seat_path(seat, project, name, agent_id)
    {
        return repair_tip.map_or(Ok(None), |_| Err(no_repair_seat()));
    }
    crate::project_main::seat_data_root(root.as_ref(), project, seat)?;
    let first_turn = task_row
        .as_ref()
        .is_some_and(|row| field(row, "state") == Some("PENDING"));
    // A repair return must prepare its chosen commit even for the same seat.
    let same_task = repair_tip.is_none()
        && task_row.as_ref().is_some_and(|row| {
            field(row, "assignee") == Some(agent_id) && field(row, "state") != Some("PENDING")
        });
    let Some(row) = root.store().get("projects", project)? else {
        return repair_tip.map_or(Ok(None), |_| Err(no_repair_seat()));
    };
    let Some(repo) = field(&row, "repo").map(Path::new) else {
        return repair_tip.map_or(Ok(None), |_| Err(no_repair_seat()));
    };
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let repair = root
        .store()
        .data_root()
        .map(|data| crate::project_main::project_reopen_command(&row, repo, data));
    let mut project_repo = GitRepo::project_record_or_legacy(verified.clone(), repo);
    if let Some(command) = repair.as_ref() {
        project_repo = project_repo.with_reopen_command(command.clone());
    }
    let resolved = wefton_feature_ports::main_ref::resolve_project_row_main(&row, |r| {
        Ok(said(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{r}^{{commit}}"),
            ],
            &project_repo,
        ))
    })?;
    let main = repair_tip.unwrap_or(&resolved.oid).to_owned();
    let returning = same_task
        && task_row.as_ref().is_some_and(|row| {
            row.fields.contains_key("returnMessage")
                && (field(row, "assignedBase") != Some(&main) || base != main)
        });
    let main_branch = if repair_tip.is_some() {
        "repair rework".to_owned()
    } else {
        resolved.branch
    };
    // A returned repair already has a selected commit. No earlier worker
    // HEAD should be fetched as part of seating it.
    let earlier_task = task.filter(|_| repair_tip.is_none());
    let mut seat_repo = GitRepo::seat_record_or_legacy(seat, verified.clone(), repo);
    if let Some(command) = repair.as_ref() {
        seat_repo = seat_repo.with_reopen_command(command.clone());
    }
    let initial = read_seat(seat, &main, &seat_repo);
    // A hand-over already put this seat's branch at its carried commit:
    // keep it — the move's own stand and the next worker start alike.
    // An unfinished hand-over otherwise refuses: no worker starts on
    // it. A seating that finds the move already landed finishes the
    // hand-over, so the worker starts on finished work.
    {
        let head = match &initial {
            SeatState::HoldsWork { head, .. } => Some(head.as_str()),
            _ => None,
        };
        if let Some(refusal) =
            crate::task_handover_carry::handover_fence(task_row.as_ref(), agent_id, head)
        {
            return Err(refusal);
        }
        if repair_tip.is_none()
            && !returning
            && let Some(head) = head
            && crate::task_handover_carry::seat_stands_on_carried(task_row.as_ref(), agent_id, head)
        {
            if let Some(id) = task_row.as_ref().map(|row| row.id.as_str()) {
                crate::task_handover_carry::finish_moved_handover(
                    store,
                    root.store(),
                    project,
                    id,
                    agent_id,
                )?;
            }
            return Ok(None);
        }
    }
    let operations = recovery::pending(root.machine_store(), project, agent_id)?;
    let mut uncommitted_missing = false;
    let mut incomplete = false;
    for operation in &operations {
        uncommitted_missing |= recovery::missing_was_uncommitted(store, operation)?;
        incomplete |= recovery::needs_completion(store, operation)?;
    }
    let has_recovery =
        uncommitted_missing || incomplete || operations.iter().any(recovery::needs_recovery);
    if !has_recovery {
        recovery::retry_notices(
            store,
            root,
            project,
            agent_id,
            seat,
            &operations,
            clock.now(),
        )?;
    }
    if !has_recovery
        && !returning
        && repair_tip.is_none()
        && cfg!(windows)
        && !first_turn
        && matches!(
            initial,
            SeatState::CleanAtMain | SeatState::HoldsWork { .. }
        )
    {
        return Ok(None);
    }
    if !has_recovery
        && !returning
        && same_task
        && matches!(
            initial,
            SeatState::CleanAtMain | SeatState::HoldsWork { .. }
        )
    {
        return Ok(None);
    }
    if repair_tip.is_none() && operations.is_empty() && matches!(initial, SeatState::CleanAtMain) {
        return settled(
            store,
            agent_id,
            earlier_task,
            seat,
            (base, &main, &main_branch),
            None,
            repo,
            verified.clone(),
        )
        .map(|()| None);
    }
    // Task-only commands do not compose an execution service. Use the same
    // native lock owner as launch, rooted at the task lifecycle's machine store.
    let lock = if existing_lock.is_some() {
        None
    } else {
        let locks = wefton_agents::agent_lock::agent_locks(
            root.clone(),
            clock.clone(),
            Arc::new(wefton_process::runtime_probe::LocalExecutableProbe),
        );
        Some(
            try_session_lock(project, agent_id, std::process::id(), |request| {
                wefton_agents::agent_lock::acquire_agent_lock(&locks, request)
            })
            .map_err(|error| {
                unreadable(
                    name,
                    seat,
                    &format!("cannot take the lifecycle lock: {}", error.message),
                )
            })?,
        )
    };
    let require_idle = || {
        if let Some(check) = existing_lock {
            check()?;
        }
        let activity = if existing_lock.is_some() {
            crate::project_main::seat_folder_activity_cause(Some(seat))?
        } else {
            seat_activity_cause(store, project, agent_id, Some(seat))?
        };
        if let Some(cause) = activity {
            return Err(unreadable(name, seat, &cause));
        }
        if let Some(lock) = &lock {
            lock.heartbeat()
                .map_err(|error| unreadable(name, seat, &error.message))?;
        }
        if let Some(check) = existing_lock {
            check()?;
        }
        Ok(())
    };
    require_idle()?;
    let seat_missing_now = matches!(initial, SeatState::Missing)
        || seat
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if (uncommitted_missing
        || (seat_missing_now && !recovery::has_live_old_kept(seat, &operations)))
        && let Some(id) = missing_seat_work(store, agent_id)?.first()
    {
        return Err(missing_work_refusal(name, id));
    }
    recovery::recover(store, root, project, agent_id, seat, clock.now())?;
    // Read again with the launch lock held. A launch could have finished
    // between the first Git read and taking the lock.
    let read = read_seat(seat, &main, &seat_repo);
    if same_task && !returning && matches!(read, SeatState::HoldsWork { .. }) {
        return Ok(None);
    }
    let missing_notice = || {
        format!(
            "Created missing seat {name} at {} from {main_branch}. Uncommitted changes in the missing folder may have been lost. / 已從 {main_branch} 重建遺失的席位 {name}：{}。原資料夾中未提交的修改可能已遺失。",
            seat.display(),
            seat.display()
        )
    };
    let (head, dirty) = match read {
        SeatState::CleanAtMain => {
            let note = uncommitted_missing.then(missing_notice);
            settled(
                store,
                agent_id,
                earlier_task,
                seat,
                (base, &main, &main_branch),
                note.clone(),
                repo,
                verified.clone(),
            )?;
            if let Some(note) = note {
                wefton_foundation::eprintln_clean!("{note}");
            }
            return Ok(None);
        }
        SeatState::HoldsWork { head, dirty } => (head, dirty),
        SeatState::Missing | SeatState::Unknown(_) => {
            let (missing, cause) = match read {
                SeatState::Unknown(cause) => (false, cause),
                _ => (true, "the folder is missing / 資料夾不存在".into()),
            };
            if missing && let Some(id) = missing_seat_work(store, agent_id)?.first() {
                return Err(missing_work_refusal(name, id));
            }
            if !missing {
                return Err(unreadable(name, seat, &cause));
            }
            let branch = wefton_projects::worktree_alloc::seat_branch_ref(
                field(&agent, "branch"),
                Some(name),
                project,
            )?
            .strip_prefix("refs/heads/")
            .map(str::to_owned)
            .unwrap_or_default();
            let work = recovery::Work::begin(root, project, agent_id, seat, true)?;
            let fresh = work.path()?;
            if fill_copy(repo, &fresh, &branch, &main).is_none() {
                return Err(unreadable(name, seat, &cause));
            }
            work.publish(root, seat, false, &require_idle)?;
            recovery::recover(store, root, project, agent_id, seat, clock.now())?;
            let note = Some(missing_notice());
            settled(
                store,
                agent_id,
                earlier_task,
                seat,
                (base, &main, &main_branch),
                note.clone(),
                repo,
                verified.clone(),
            )?;
            if let Some(note) = note {
                wefton_foundation::eprintln_clean!("{note}");
            }
            return Ok(None);
        }
    };
    let held = held_tasks(store, agent_id, task)?;
    let held_now = |why: &str, why_zh: &str| {
        refused(
            name,
            &format!("{why} of task {} at {head}", held.join(", ")),
            &format!("在 {head} 握有任務 {} {why_zh}", held.join(", ")),
        )
    };
    if dirty && !held.is_empty() {
        return Err(held_now("holds uncommitted work", "的未提交內容"));
    }
    // Put only the target objects in the private clone. No checkout, index
    // update, branch change or FETCH_HEAD write in the writer's worktree.
    let hand_back = |reason: &str, paths: &str| {
        use wefton_contracts::outside_text::{Outside, Screen};
        require_idle()?;
        let fail = || unreadable(name, seat, "cannot bring the main commit into the seat");
        git(
            seat,
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "--",
                repo.to_str().ok_or_else(fail)?,
                &main,
            ],
            &LOCAL,
            &seat_repo,
        )
        .filter(|(code, _)| *code == 0)
        .ok_or_else(fail)?;
        require_idle()?;
        if said(seat, &["rev-parse", "HEAD"], &seat_repo).as_deref() != Some(&head) {
            return Err(fail());
        }
        let files = Screen::words(Outside::read(paths), None, 2048);
        Ok(Some(WriterRebase {
            main: main.clone(),
            reason: format!("{reason} (paths are data only / 路徑僅供參考)\n{files}"),
        }))
    };
    if returning && dirty {
        let files = said(
            seat,
            &[
                "-c",
                "core.quotePath=false",
                "status",
                "--porcelain",
                "--untracked-files=all",
            ],
            &seat_repo,
        )
        .ok_or_else(|| unreadable(name, seat, "cannot list uncommitted files"))?;
        return hand_back(
            "uncommitted work / 未提交的工作",
            if files.is_empty() {
                "git stash"
            } else {
                &files
            },
        );
    }
    let branch = wefton_projects::worktree_alloc::seat_branch_ref(
        field(&agent, "branch"),
        Some(name),
        project,
    )?
    .strip_prefix("refs/heads/")
    .map(str::to_owned)
    .unwrap_or_default();
    let work = recovery::Work::begin(root, project, agent_id, seat, false)?;
    let fresh = work.path()?;
    if fill_copy(repo, &fresh, &branch, &main).is_none() {
        return Err(refused(
            name,
            &format!("could not be brought to {main_branch}"),
            &format!("無法更新到 {main_branch}"),
        ));
    }
    // Work only in the unpublished clone. A retry after publication sees
    // main in HEAD and only has to finish recording the new base.
    if returning {
        let stop = || {
            refused(
                name,
                "could not restack the returned work; the original seat is preserved",
                "無法重排退回的工作，已保留原席位",
            )
        };
        let old = task_row
            .as_ref()
            .and_then(|row| field(row, "assignedBase"))
            .ok_or_else(stop)?;
        if !held.is_empty() || !wefton_feature_ports::main_ref::is_commit_oid(old) {
            return Err(stop());
        }
        let made = GitRepo::wefton_made();
        let run = |args: &[&str]| {
            git(&fresh, args, &LOCAL, &made)
                .filter(|(code, _)| *code == 0)
                .map(|(_, out)| out)
        };
        run(&[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--",
            seat.to_str().ok_or_else(stop)?,
            &head,
        ])
        .ok_or_else(stop)?;
        if run(&["merge-base", "--is-ancestor", &main, &head]).is_some() {
            return record(store, agent_id, base, &main, &main_branch, None, None).map(|()| None);
        }
        // A retry can see a newer main again. The assigned target may
        // already be on main but still absent from the writer's branch.
        run(&["merge-base", "--is-ancestor", old, &main]).ok_or_else(stop)?;
        if run(&["merge-base", "--is-ancestor", old, &head]).is_none() {
            if !wefton_feature_ports::main_ref::is_commit_oid(base) {
                return Err(stop());
            }
            run(&["merge-base", "--is-ancestor", base, &head]).ok_or_else(stop)?;
            run(&["merge-base", "--is-ancestor", base, old]).ok_or_else(stop)?;
        }
        if run(&["merge-base", "--is-ancestor", &head, &main]).is_none()
            && run(&[
                "-c",
                "user.name=Wefton",
                "-c",
                "user.email=wefton@localhost",
                "-c",
                "core.hooksPath=",
                "cherry-pick",
                "--keep-redundant-commits",
                &format!("{main}..{head}"),
            ])
            .is_none()
        {
            let files = run(&[
                "-c",
                "core.quotePath=false",
                "diff",
                "--name-only",
                "--diff-filter=U",
                "--",
            ])
            .ok_or_else(stop)?;
            if !files.is_empty() {
                return hand_back("replay conflicts / 重播提交發生衝突", &files);
            }
            // Cherry-pick cannot choose a mainline for a merge. Keep that
            // choice with the writer, without guessing on other Git errors.
            let merge = run(&["rev-list", "--merges", "-1", &format!("{main}..{head}")])
                .filter(|oid| wefton_feature_ports::main_ref::is_commit_oid(oid))
                .ok_or_else(stop)?;
            return hand_back(
                &format!("merge commit {merge} needs manual replay / 請手動重播合併提交 {merge}"),
                "",
            );
        }
    }
    let Some(missing) = returning.then_some(true).or_else(|| {
        cfg!(windows)
            .then_some(true)
            .or_else(|| unlanded(&fresh, seat, &main))
    }) else {
        return Err(unreadable(
            name,
            seat,
            &format!("Git could not compare its work with {main_branch}"),
        ));
    };
    if missing && !held.is_empty() {
        return Err(held_now(
            &format!("holds work that is not on {main_branch}"),
            &format!("尚未進 {main_branch} 的內容"),
        ));
    }
    let unchanged = || {
        require_idle()?;
        match read_seat(seat, &main, &seat_repo) {
            SeatState::HoldsWork {
                head: current,
                dirty: changed,
            } if current == head && changed == dirty => Ok(()),
            _ => Err(unreadable(
                name,
                seat,
                "the seat changed while preparing its replacement",
            )),
        }
    };
    let operation = work.publish(root, seat, missing || dirty, &unchanged)?;
    let kept = recovery::recover(store, root, project, agent_id, seat, clock.now())?
        .into_iter()
        .find(|(id, _)| id == &operation)
        .map(|(_, path)| path);
    let note = if missing || dirty {
        kept.map(|path| {
            let short = head.get(..12).unwrap_or(&head);
            let reference = format!("refs/wefton/kept/{name}/{short}");
            let whose = GitRepo::seat_record_or_legacy(&path, verified.clone(), repo);
            let made_ref = git(&path, &["update-ref", &reference, &head], &[], &whose)
                .is_some_and(|(code, _)| code == 0);
            if made_ref {
                format!(
                    "What the seat held before is kept in {} (commit {head}, ref {reference} there). / 席位原有內容保留在 {}（提交 {head}，ref {reference}）。",
                    path.display(), path.display()
                )
            } else {
                format!(
                    "What the seat held before is kept in {} (commit {head}). / 席位原有內容保留在 {}（提交 {head}）。",
                    path.display(), path.display()
                )
            }
        })
    } else {
        None
    };
    settled(
        store,
        agent_id,
        earlier_task,
        seat,
        (base, &main, &main_branch),
        note,
        repo,
        verified,
    )
    .map(|()| None)
}

/// The seat stands at main: bring the task's earlier commits along, if another
/// worker made some, and write down where the seat is.
#[allow(clippy::too_many_arguments)]
fn settled(
    store: &dyn StorePort,
    agent: &str,
    task: Option<&str>,
    seat: &Path,
    moved: (&str, &str, &str),
    kept: Option<String>,
    repo: &Path,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Result<(), WeftonError> {
    let earlier = task.and_then(|task| {
        bring_earlier(store, task, agent, seat, repo, verified.clone())
            .map(|name| (task.to_owned(), name))
    });
    record(store, agent, moved.0, moved.1, moved.2, kept, earlier)
}

fn record(
    store: &dyn StorePort,
    agent: &str,
    base: &str,
    main: &str,
    main_branch: &str,
    kept: Option<String>,
    earlier: Option<(String, String)>,
) -> Result<(), WeftonError> {
    if base == main && kept.is_none() && earlier.is_none() {
        return Ok(());
    }
    let mut note = BTreeMap::from([
        ("main".to_owned(), JsonValue::String(main.to_owned())),
        (
            "mainBranch".to_owned(),
            JsonValue::String(main_branch.to_owned()),
        ),
    ]);
    if let Some(kept) = kept {
        note.insert("kept".to_owned(), JsonValue::String(kept));
    }
    if let Some((task, name)) = earlier {
        note.insert("task".to_owned(), JsonValue::String(task));
        note.insert("earlier".to_owned(), JsonValue::String(name));
    }
    store.update("agents", agent, None, &mut |record| {
        record
            .fields
            .insert("base".into(), JsonValue::String(main.to_owned()));
        record
            .fields
            .insert("folderMoved".into(), JsonValue::Object(note.clone()));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct TestClock;
    impl ClockPort for TestClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::SystemTime::now()
        }
        fn sleep(&self, _ms: u64) {}
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(refused("test", "no clock", "無時鐘"))
        }
    }

    const BRANCH: &str = "wefton/p/eng";

    fn run(folder: &Path, args: &[&str]) -> String {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let fresh = GitRepo::wefton_made();
        said(folder, &[&who[..], args].concat(), &fresh).unwrap_or_else(|| panic!("git {args:?}"))
    }

    fn commit(folder: &Path, file: &str) -> String {
        std::fs::write(folder.join(file), file).unwrap();
        run(folder, &["add", "-A"]);
        run(folder, &["commit", "-qm", file]);
        run(folder, &["rev-parse", "HEAD"])
    }

    /// A second worker's seat gets the first one's commits under their own name,
    /// and keeps its own branch where it was.
    #[test]
    fn the_earlier_workers_commits_are_brought_into_the_new_seat() {
        let (dir, repo, first, _base) = moved();
        let tip = commit(&first, "work");
        let second = dir.path().join("second");
        run(
            dir.path(),
            &[
                "clone",
                "-q",
                repo.to_str().unwrap(),
                second.to_str().unwrap(),
            ],
        );
        let before = run(&second, &["rev-parse", "HEAD"]);
        let name = fetch_earlier(&second, &first, "abc", &repo, None).expect("fetched");
        assert_eq!(run(&second, &["rev-parse", &name]), tip);
        assert_eq!(run(&second, &["rev-parse", "HEAD"]), before);
    }

    /// A repository, a seat cloned from it at `base`, and main moved on.
    fn moved() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
        String,
    ) {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let seat = root.path().join("seats/eng");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(seat.parent().unwrap()).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "cache/\n").unwrap();
        let base = commit(&repo, "start");
        // Start with the same remote-free seat the runner publishes.
        std::fs::create_dir(&seat).unwrap();
        fill_copy(&repo, &seat, BRANCH, &base).unwrap();
        assert_eq!(run(&seat, &["remote"]), "");
        assert_eq!(run(&seat, &["branch", "--list", "main"]), "");
        commit(&repo, "later");
        (root, repo, seat, base)
    }

    fn missing(repo: &Path, seat: &Path) -> bool {
        let main = run(repo, &["rev-parse", "main"]);
        let fresh = fresh_copy(repo, seat, BRANCH, &main).unwrap();
        unlanded(&fresh, seat, &main).unwrap()
    }

    #[test]
    fn fresh_copy_starts_at_main_without_touching_the_old_seat() {
        let (_root, repo, seat, _base) = moved();
        std::fs::create_dir(seat.join("cache")).unwrap();
        std::fs::write(seat.join("cache/built"), "x").unwrap();
        assert!(!missing(&repo, &seat), "its start is on main");
        let main = run(&repo, &["rev-parse", "main"]);
        let fresh = fresh_copy(&repo, &seat, BRANCH, &main).unwrap();
        assert_eq!(run(&fresh, &["rev-parse", "HEAD"]), main);
        assert_eq!(run(&fresh, &["symbolic-ref", "--short", "HEAD"]), BRANCH);
        assert!(seat.join("cache/built").is_file());
    }

    #[test]
    fn a_commit_main_does_not_hold_is_seen() {
        let (_root, repo, seat, _base) = moved();
        commit(&seat, "own");
        assert!(missing(&repo, &seat));
    }

    #[test]
    fn a_commit_main_holds_as_another_commit_or_squashed_counts_as_there() {
        let (_root, repo, seat, _base) = moved();
        commit(&seat, "work");
        commit(&repo, "work");
        assert!(!missing(&repo, &seat), "replayed onto a later main");
        commit(&seat, "one");
        commit(&seat, "two");
        std::fs::write(repo.join("one"), "one").unwrap();
        std::fs::write(repo.join("two"), "two").unwrap();
        run(&repo, &["add", "-A"]);
        run(&repo, &["commit", "-qm", "both in one"]);
        assert!(!missing(&repo, &seat), "squashed");
    }

    /// R8 seat refresh: the project is a linked worktree, and a seat behind main is still
    /// brought forward to it.
    #[test]
    fn stand_on_a_linked_worktree_project_brings_the_seat_forward() {
        use wefton_state_ports::store::InsertRecord;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        run(&main, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("file.txt"), "a\n").unwrap();
        run(&main, &["add", "-A"]);
        run(&main, &["commit", "-qm", "a"]);
        let project = "proj_0123456789abcdef0123456789abcdef";
        let linked = root.join("linked");
        run(
            &main,
            &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");
        // The seat is a full checkout behind main.
        let data = root.join("data");
        std::fs::create_dir(&data).unwrap();
        let seat = data.join("worktrees").join(project).join("w1");
        std::fs::create_dir_all(seat.parent().unwrap()).unwrap();
        run(
            &root,
            &[
                "clone",
                "-q",
                main.to_str().unwrap(),
                seat.to_str().unwrap(),
            ],
        );
        let behind = run(&seat, &["rev-parse", "HEAD"]);
        std::fs::write(main.join("file.txt"), "b\n").unwrap();
        run(&main, &["add", "-A"]);
        run(&main, &["commit", "-qm", "b"]);
        let ahead = run(&main, &["rev-parse", "refs/heads/main"]);
        assert_ne!(behind, ahead);

        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.clone(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            });
        let audit = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(10),
                max_segment_bytes: 5_000_000,
            },
        );
        let fs = std::sync::Arc::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap(),
        );
        let creds = wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap();
        let state: Arc<dyn wefton_state_ports::store::StatePorts> =
            Arc::new(wefton_storage::st_store::storage_state_ports(
                store,
                audit,
                Box::new(fs.as_ref().clone()),
                Box::new(creds),
            ));
        // The row the person's open would have stored for this linked worktree.
        let common = main.join(".git").canonicalize().unwrap();
        let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: [
                        (
                            "repo".to_string(),
                            JsonValue::String(linked.to_str().unwrap().to_owned()),
                        ),
                        (
                            wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.to_string(),
                            stored.json(),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let project_store = state.project_store(project).unwrap();
        let clock: Arc<dyn ClockPort> = Arc::new(TestClock);
        project_store
            .insert(
                "agents",
                &InsertRecord {
                    id: "w1".into(),
                    fields: [
                        ("name".to_string(), JsonValue::String("w1".into())),
                        ("base".to_string(), JsonValue::String(behind)),
                        (
                            "worktree".to_string(),
                            JsonValue::String(seat.to_str().unwrap().to_owned()),
                        ),
                        ("role".to_string(), JsonValue::String("worker".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        stand(project_store, &state, &clock, project, "w1", None).unwrap();
        assert_eq!(run(&seat, &["rev-parse", "HEAD"]), ahead);
    }
}

#[cfg(all(test, windows))]
mod windows_missing_seat_tests {
    use super::*;
    use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
    use wefton_state_ports::store::DurableCommit;

    struct UnusedCredentialPort;
    impl CredentialPort for UnusedCredentialPort {
        fn save(
            &self,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
            _: &[u8],
        ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
            Err(unreadable("test", Path::new(""), "unused"))
        }
        fn acquire(
            &self,
            _: &CredentialReference,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
        ) -> Result<Box<dyn CredentialLease>, WeftonError> {
            Err(unreadable("test", Path::new(""), "unused"))
        }
    }

    #[test]
    fn seat_windows_recorded_copy_recovers_and_publishes() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let repo = root.path().join("repo");
        let project = "proj_0123456789abcdef0123456789abcdef";
        let agent = "agent_0123456789abcdef0123456789abcdef";
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&repo).unwrap();
        let opts = |dir| wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        };
        let store = wefton_storage::st_store::open_file_store(opts(data.clone()));
        let project_store =
            wefton_storage::st_store::open_file_store(opts(data.join("projects").join(project)));
        let audit = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(10),
                max_segment_bytes: 5_000_000,
            },
        );
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
        let root: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(UnusedCredentialPort),
        ));
        let seat = root
            .filesystem()
            .bound_data_root()
            .unwrap()
            .join("worktrees")
            .join(project)
            .join("worker");
        std::fs::create_dir_all(seat.parent().unwrap()).unwrap();
        let who = GitRepo::wefton_made();
        let run =
            |args: &[&str]| assert_eq!(git(&repo, args, &[], &who).unwrap().0, 0, "git {args:?}");
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("file"), "work").unwrap();
        run(&["add", "file"]);
        run(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        let main = said(&repo, &["rev-parse", "HEAD"], &who).unwrap();
        let stranger = seat.with_file_name(".new-worker");
        std::fs::create_dir(&stranger).unwrap();
        std::fs::write(stranger.join("keep"), "strange").unwrap();

        let incomplete = recovery::Work::begin(&root, project, agent, &seat, true).unwrap();
        std::fs::write(incomplete.path().unwrap().join("partial"), "keep").unwrap();
        drop(incomplete);
        let kept = recovery::recover(
            &project_store,
            &root,
            project,
            agent,
            &seat,
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(kept[0].1.join("partial")).unwrap(),
            "keep"
        );
        let fresh = recovery::Work::begin(&root, project, agent, &seat, true).unwrap();
        fill_copy(&repo, &fresh.path().unwrap(), "wefton/p/worker", &main).unwrap();
        fresh.publish(&root, &seat, false, &|| Ok(())).unwrap();
        recovery::recover(
            &project_store,
            &root,
            project,
            agent,
            &seat,
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(
            said(&seat, &["rev-parse", "HEAD"], &who).as_deref(),
            Some(main.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(stranger.join("keep")).unwrap(),
            "strange"
        );

        std::fs::write(seat.join("old-work"), "keep").unwrap();
        let next = recovery::Work::begin(&root, project, agent, &seat, false).unwrap();
        fill_copy(&repo, &next.path().unwrap(), "wefton/p/worker", &main).unwrap();
        next.publish(&root, &seat, true, &|| Ok(())).unwrap();
        let kept = recovery::recover(
            &project_store,
            &root,
            project,
            agent,
            &seat,
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(kept[0].1.join("old-work")).unwrap(),
            "keep"
        );
    }
}
