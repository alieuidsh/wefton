use super::*;

impl Pending {
    pub(super) fn fresh(
        plan: &CarryPlan,
        old: &str,
        validated: &Validated,
        prev: Option<JsonValue>,
        prev_base: Option<String>,
    ) -> Self {
        let (kind, word) = if plan.without_work {
            ("skipped".to_string(), String::new())
        } else if validated.carry {
            ("carry".to_string(), String::new())
        } else {
            ("none".to_string(), validated.word.clone())
        };
        Self {
            from: old.to_string(),
            to: plan.seat.to_string(),
            kind,
            step: "valid".to_string(),
            carried: None,
            unfinished: None,
            branch: validated.branch.clone(),
            prev_base,
            prev_head: validated.prev_head.clone(),
            prev_ref: validated.prev_ref.clone(),
            old_head: validated.work.head.clone(),
            old_folder: validated.old_folder.clone(),
            new_folder: validated.new_folder.clone(),
            files: validated.work.uncommitted_files(),
            skipped: 0,
            ignored_names: validated.work.ignored_names.clone(),
            ignored_total: validated.work.ignored_total,
            ignored_capped: validated.work.ignored_capped,
            secret_names: validated
                .work
                .secrets
                .iter()
                .take(CARRY_MAX_NAMES)
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect(),
            secret_total: validated.work.secrets.len(),
            state_note: validated.work.state_note.clone(),
            word,
            prev,
        }
    }

    pub(super) fn fresh_none(
        plan: &CarryPlan,
        old: &str,
        new_folder: &str,
        word: &str,
        prev: Option<JsonValue>,
    ) -> Self {
        Self {
            from: old.to_string(),
            to: plan.seat.to_string(),
            kind: "none".to_string(),
            step: "valid".to_string(),
            carried: None,
            unfinished: None,
            branch: String::new(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: String::new(),
            new_folder: new_folder.to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: word.to_string(),
            prev,
        }
    }

    pub(super) fn value(&self, seat: &str) -> JsonValue {
        let strings = |names: &[String]| {
            JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect())
        };
        let maybe = |sha: &Option<String>| match sha {
            Some(sha) => JsonValue::String(sha.clone()),
            None => JsonValue::Null,
        };
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String(self.from.clone())),
            ("to".to_string(), JsonValue::String(seat.to_string())),
            (
                "at".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(now_secs())),
            ),
            ("kind".to_string(), JsonValue::String(self.kind.clone())),
            ("step".to_string(), JsonValue::String(self.step.clone())),
            ("carried".to_string(), maybe(&self.carried)),
            ("unfinished".to_string(), maybe(&self.unfinished)),
            ("branch".to_string(), JsonValue::String(self.branch.clone())),
            ("prevBase".to_string(), maybe(&self.prev_base)),
            ("prevHead".to_string(), maybe(&self.prev_head)),
            ("prevRef".to_string(), maybe(&self.prev_ref)),
            ("oldHead".to_string(), maybe(&self.old_head)),
            (
                "oldFolder".to_string(),
                JsonValue::String(self.old_folder.clone()),
            ),
            (
                "newFolder".to_string(),
                JsonValue::String(self.new_folder.clone()),
            ),
            (
                "uncommittedFiles".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.files as u64)),
            ),
            (
                "skipped".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.skipped as u64)),
            ),
            ("ignoredNames".to_string(), strings(&self.ignored_names)),
            (
                "ignoredTotal".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.ignored_total as u64)),
            ),
            (
                "ignoredCapped".to_string(),
                JsonValue::Bool(self.ignored_capped),
            ),
            ("secretNames".to_string(), strings(&self.secret_names)),
            (
                "secretTotal".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.secret_total as u64)),
            ),
            (
                "stateNote".to_string(),
                JsonValue::String(self.state_note.clone()),
            ),
            ("word".to_string(), JsonValue::String(self.word.clone())),
            (
                "prev".to_string(),
                self.prev.clone().unwrap_or(JsonValue::Null),
            ),
        ]))
    }
}

/// The pending marker's shape, when this task's hand-over is in
/// flight. Unknown shapes are not ours: `None`, so the caller treats
/// the task as unmarked.
pub(super) fn read_pending(task: &wefton_state_ports::store::StoredRecord) -> Option<Pending> {
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return None;
    };
    if !matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "pending") {
        return None;
    }
    let text = |key: &str| match carried.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let names = |key: &str| match carried.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(name) => Some(name.clone()),
                _ => None,
            })
            .take(CARRY_MAX_NAMES)
            .collect(),
        _ => Vec::new(),
    };
    let count = |key: &str| match carried.get(key) {
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0) as usize,
        _ => 0,
    };
    let from = text("from")?;
    let to = text("to").filter(|to| !to.trim().is_empty())?;
    let kind = text("kind").filter(|kind| matches!(kind.as_str(), "carry" | "none" | "skipped"))?;
    let step = text("step").filter(|step| matches!(step.as_str(), "valid" | "built" | "branch"))?;
    // A hand-over of an unassigned task has no previous seat. Its
    // marker must still be recognisable after the move commits.
    if from.trim().is_empty()
        && !(from.is_empty()
            && kind == "none"
            && step == "valid"
            && text("word").as_deref() == Some("no-owner"))
    {
        return None;
    }
    Some(Pending {
        from,
        to,
        kind,
        step,
        carried: text("carried").filter(|sha| is_commit_id(sha)),
        unfinished: text("unfinished").filter(|sha| is_commit_id(sha)),
        branch: text("branch").unwrap_or_default(),
        prev_base: text("prevBase"),
        prev_head: text("prevHead").filter(|sha| is_commit_id(sha)),
        prev_ref: text("prevRef"),
        old_head: text("oldHead").filter(|sha| is_commit_id(sha)),
        old_folder: text("oldFolder").unwrap_or_default(),
        new_folder: text("newFolder").unwrap_or_default(),
        files: count("uncommittedFiles"),
        skipped: count("skipped"),
        ignored_names: names("ignoredNames"),
        ignored_total: count("ignoredTotal"),
        ignored_capped: matches!(carried.get("ignoredCapped"), Some(JsonValue::Bool(true))),
        secret_names: names("secretNames"),
        secret_total: count("secretTotal"),
        state_note: text("stateNote").unwrap_or_default(),
        word: text("word").unwrap_or_default(),
        prev: match carried.get("prev") {
            Some(JsonValue::Null) | None => None,
            Some(value) => Some(value.clone()),
        },
    })
}

/// Whether the seat already stands on its carried commit: the pending
/// or final record names this seat and this head. Seating keeps such a
/// branch as it is — the move's own stand and the next worker start
/// alike.
pub(crate) fn seat_stands_on_carried(
    task: Option<&wefton_state_ports::store::StoredRecord>,
    agent_id: &str,
    head: &str,
) -> bool {
    let Some(task) = task else {
        return false;
    };
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let state = match carried.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return false,
    };
    if state != "pending" && state != "carried" {
        return false;
    }
    let to = match carried.get("to") {
        Some(JsonValue::String(to)) => to.as_str(),
        _ => return false,
    };
    if to != agent_id {
        return false;
    }
    match carried.get("carried") {
        Some(JsonValue::String(sha)) => sha == head,
        _ => false,
    }
}

/// Whether seating this task on this seat must refuse: a hand-over is
/// unfinished and this stand is neither its kept branch nor the move's
/// own stand for a carry-free marker.
pub(crate) fn handover_fence(
    task: Option<&wefton_state_ports::store::StoredRecord>,
    agent_id: &str,
    head: Option<&str>,
) -> Option<WeftonError> {
    let task = task?;
    let found = read_pending(task)?;
    if found.kind == "carry"
        && found.to == agent_id
        && let (Some(carried), Some(head)) = (found.carried.as_deref(), head)
        && carried == head
    {
        return None;
    }
    if found.kind != "carry" && found.to == agent_id {
        return None;
    }
    Some(refused(
        "handover_carry_pending",
        format!(
            "hand-over of this task from {} to {} is unfinished (step {}); re-run the same hand-over to finish it before starting work / 此任務從 {} 移交給 {} 未完成（步驟 {}）；動手前請重跑同一移交完成它",
            found.from, found.to, found.step, found.from, found.to, found.step,
        ),
        "",
    ))
}

/// Whether the task's carry record already stands finished for this
/// hand-over (a rival run wrote it first).
pub(super) fn final_is_ours(plan: &CarryPlan, found: &Pending) -> bool {
    let Ok(Some(task)) = plan.store.get("tasks", plan.task_id) else {
        return false;
    };
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let state =
        matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "carried");
    let to = matches!(carried.get("to"), Some(JsonValue::String(to)) if to == plan.seat);
    let from = matches!(carried.get("from"), Some(JsonValue::String(from)) if from == &found.from);
    state && to && from
}

pub(super) fn record_failure() -> WeftonError {
    refused(
        "handover_carry_record",
        "hand-over cannot write the carry record — run the same hand-over again / 移交無法寫入攜帶記錄——請重跑同一移交"
            .to_string(),
        "",
    )
}

/// A lost compare-and-set: another hand-over of this task took the
/// row first, and the route re-reads and either resumes the same
/// hand-over or refuses against the rival.
pub(super) fn clash() -> WeftonError {
    refused(
        "handover_carry_clash",
        "another hand-over of this task took it first; routing again / 另一個此任務的移交已先寫入；重新安排"
            .to_string(),
        "",
    )
}

pub(super) fn write_pending(
    plan: &CarryPlan,
    found: &Pending,
    version: u64,
) -> Result<u64, WeftonError> {
    write_record(plan, found.value(plan.seat), version)
}

pub(super) fn write_final(
    plan: &CarryPlan,
    value: JsonValue,
    version: u64,
) -> Result<u64, WeftonError> {
    write_record(plan, value, version)
}

/// Write the carry record only when the row still stands where this
/// run read it. A lost compare-and-set is a clash: another hand-over
/// of this task took the row first, and the route re-reads and either
/// resumes the same hand-over or refuses against the rival. Returns
/// the row version after the write.
fn write_record(plan: &CarryPlan, value: JsonValue, version: u64) -> Result<u64, WeftonError> {
    match plan
        .store
        .update("tasks", plan.task_id, Some(version), &mut |row| {
            row.fields.insert(CARRIED_FIELD.into(), value.clone());
            Ok(Some(row.clone()))
        }) {
        Ok(committed) => Ok(committed.value.version),
        Err(error) if error.code == ErrorCode::Conflict => Err(clash()),
        Err(_) => Err(record_failure()),
    }
}

/// Put back the record the marker replaced (or remove the marker when
/// there was none), so a refused move overwrites nothing. Only when
/// the row still stands at the version this run wrote or read,
/// holding THIS hand-over's marker. Another writer took the row
/// first: keep its write and say whose it is, never overwrite it.
pub(super) fn restore_prev_record(plan: &CarryPlan, found: &Pending, version: u64) {
    let prev = found.prev.clone();
    match plan
        .store
        .update("tasks", plan.task_id, Some(version), &mut |row| {
            if !marker_is_ours(row, plan.seat, found) {
                return Ok(None);
            }
            match &prev {
                Some(value) => {
                    row.fields.insert(CARRIED_FIELD.into(), value.clone());
                }
                None => {
                    row.fields.remove(CARRIED_FIELD);
                }
            }
            Ok(Some(row.clone()))
        }) {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => name_current_holder(plan),
        Err(_) => {}
    }
}

/// Say whose write the row holds now, when a restore finds the row
/// moved on: the rival's hand-over by its ends and step, else another
/// writer's write. Our own marker (our move landed first) stays quiet.
fn name_current_holder(plan: &CarryPlan) {
    let holder = plan
        .store
        .get("tasks", plan.task_id)
        .ok()
        .flatten()
        .and_then(|task| read_pending(&task));
    match holder {
        Some(found) if found.to == plan.seat => {}
        Some(found) => {
            wefton_foundation::eprintln_clean!(
                "another hand-over of this task ({} to {}, step {}) took the row first; keeping its marker / 此任務另一個移交（{} 到 {}，步驟 {}）已先寫入；保留其標記",
                found.from,
                found.to,
                found.step,
                found.from,
                found.to,
                found.step,
            );
        }
        None => {
            wefton_foundation::eprintln_clean!(
                "another writer took this task's row first; keeping its write / 此任務已有其他寫入者先寫入；保留其寫入",
            );
        }
    }
}

/// Whether the row's carry record is still this hand-over's pending
/// marker (same ends and kind), rather than a rival's write.
fn marker_is_ours(
    row: &wefton_state_ports::store::StoredRecord,
    seat: &str,
    found: &Pending,
) -> bool {
    let Some(JsonValue::Object(carried)) = row.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let text = |key: &str| match carried.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    matches!(text("state"), Some("pending"))
        && text("from") == Some(found.from.as_str())
        && text("to") == Some(seat)
        && text("kind") == Some(found.kind.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_round_trip_keeps_steps_and_prev() {
        let prev = JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        )]));
        let sha = "a".repeat(40);
        let pending = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some(sha.clone()),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: Some("e".repeat(40)),
            prev_head: Some("b".repeat(40)),
            prev_ref: Some("refs/heads/wefton/p/w2".to_string()),
            old_head: Some("c".repeat(40)),
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 3,
            skipped: 1,
            ignored_names: vec!["cache/".to_string()],
            ignored_total: 2,
            ignored_capped: false,
            secret_names: vec![".env".to_string()],
            secret_total: 1,
            state_note: String::new(),
            word: String::new(),
            prev: Some(prev),
        };
        let value = pending.value("w2");
        let task = wefton_state_ports::store::StoredRecord {
            id: "t".to_string(),
            version: 0,
            fields: BTreeMap::from([(CARRIED_FIELD.to_string(), value)]),
        };
        let back = read_pending(&task).expect("reads");
        assert_eq!(back.from, "w1");
        assert_eq!(back.to, "w2");
        assert_eq!(back.step, "branch");
        assert_eq!(back.carried.as_deref(), Some(sha.as_str()));
        assert_eq!(back.files, 3);
        assert!(back.prev.is_some());
        assert!(seat_stands_on_carried(Some(&task), "w2", &sha));
        assert!(!seat_stands_on_carried(Some(&task), "w2", &"d".repeat(40)));
        assert!(handover_fence(Some(&task), "w2", Some(&sha)).is_none());
        assert!(handover_fence(Some(&task), "w1", None).is_some());
        // Unknown states are not ours.
        let mut other = task.fields.clone();
        other.insert(
            CARRIED_FIELD.to_string(),
            JsonValue::Object(BTreeMap::from([(
                "state".to_string(),
                JsonValue::String("mystery".to_string()),
            )])),
        );
        let other = wefton_state_ports::store::StoredRecord {
            id: "t".to_string(),
            version: 0,
            fields: other,
        };
        assert!(read_pending(&other).is_none());
        assert!(handover_fence(Some(&other), "w1", None).is_none());
    }

    /// A carry plan over fake stores with the task row holding our
    /// pending marker; `prev` is the record the marker replaced.
    /// Returns the plan and our pending marker.
    fn marked_plan<'a>(
        store: &'a wefton_testkit::store::FakeStore,
        root_store: &'a wefton_testkit::store::FakeStore,
        prev: Option<JsonValue>,
    ) -> (CarryPlan<'a>, Pending) {
        use wefton_state_ports::store::InsertRecord;
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some("a".repeat(40)),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev,
        };
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        ("assignee".to_string(), JsonValue::String("w1".to_string())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .unwrap();
        let plan = CarryPlan {
            store,
            root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        (plan, found)
    }

    /// A rival's pending marker for ANOTHER seat, as a row value.
    fn rival_marker() -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String("w1".to_string())),
            ("to".to_string(), JsonValue::String("w3".to_string())),
            ("kind".to_string(), JsonValue::String("carry".to_string())),
            ("step".to_string(), JsonValue::String("valid".to_string())),
        ]))
    }

    #[test]
    fn build_without_a_marker_clashes_for_a_reroute() {
        use wefton_state_ports::store::InsertRecord;
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        // A same-seat run finished while this one stood: the final
        // record, no pending marker — the build clashes so the route
        // re-reads and confirms the finished hand-over.
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([(
                        CARRIED_FIELD.to_string(),
                        JsonValue::Object(BTreeMap::from([(
                            "state".to_string(),
                            JsonValue::String("carried".to_string()),
                        )])),
                    )]),
                },
            )
            .unwrap();
        let plan = CarryPlan {
            store: &store,
            root_store: &root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let error = found_from(&plan).expect_err("a finished row clashes the build");
        assert!(is_clash(&error), "{error:?}");
    }

    #[test]
    fn restore_puts_prev_back_on_our_version() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let prev = JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        )]));
        let (plan, found) = marked_plan(&store, &root_store, Some(prev.clone()));
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.fields.get(CARRIED_FIELD), Some(&prev));
    }

    /// A rival's pending marker for the SAME seat (a re-mark at an
    /// older step): same ends and kind, so only the version tells it
    /// from ours.
    fn same_seat_rival_marker() -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String("w1".to_string())),
            ("to".to_string(), JsonValue::String("w2".to_string())),
            ("kind".to_string(), JsonValue::String("carry".to_string())),
            ("step".to_string(), JsonValue::String("valid".to_string())),
        ]))
    }

    #[test]
    fn restore_on_a_stale_version_keeps_the_same_seat_rival_marker() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let (plan, found) = marked_plan(&store, &root_store, None);
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        // A same-seat rival's newer marker (same ends and kind, an
        // older step), then our stale restore: kept whole, never
        // overwritten.
        store
            .update("tasks", "task_test", None, &mut |row| {
                row.fields
                    .insert(CARRIED_FIELD.into(), same_seat_rival_marker());
                Ok(Some(row.clone()))
            })
            .unwrap();
        let rival_at = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.version, rival_at);
        assert_eq!(
            row.fields.get(CARRIED_FIELD),
            Some(&same_seat_rival_marker())
        );
    }

    #[test]
    fn restore_on_a_stale_version_keeps_the_rival_marker() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let (plan, found) = marked_plan(&store, &root_store, None);
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        // A rival's newer marker, then our stale restore: kept whole,
        // never overwritten.
        store
            .update("tasks", "task_test", None, &mut |row| {
                row.fields.insert(CARRIED_FIELD.into(), rival_marker());
                Ok(Some(row.clone()))
            })
            .unwrap();
        let rival_at = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.version, rival_at);
        assert_eq!(row.fields.get(CARRIED_FIELD), Some(&rival_marker()));
    }
}
