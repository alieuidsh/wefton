use super::*;
pub(super) struct WatchRequest {
    pub(super) trees: Arc<
        std::sync::Mutex<
            Vec<(
                wefton_contracts::platform_tree_records::ProcessTreeIdentity,
                bool,
            )>,
        >,
    >,
    pub(super) store: Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(super) process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub(super) clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub(super) project_id: String,
    pub(super) row_id: String,
    pub(super) run_id: String,
    pub(super) data_dir: std::path::PathBuf,
    pub(super) typed_liveness: bool,
    pub(super) failure_limit: u64,
    pub(super) done: ChildDone,
    pub(super) stopping: Arc<std::sync::atomic::AtomicBool>,
}

pub fn note_child_activity(
    store: &dyn wefton_state_ports::store::StorePort,
    row_id: &str,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) {
    let now_ms = clock
        .now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .ok()
        .and_then(|ms| u64::try_from(ms).ok());
    let Some(now_ms) = now_ms else { return };
    let Ok(Some(record)) = store.get(COLL_RUNNING, row_id) else {
        return;
    };
    let _ = store.update(COLL_RUNNING, row_id, Some(record.version), &mut |current| {
        current.fields.insert(
            "last_activity_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        );
        current.fields.insert(
            "last_activity_at".into(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        );
        Ok(Some(current.clone()))
    });
}

fn drain_stream(
    store: &dyn wefton_state_ports::store::StorePort,
    row_id: &str,
    mut stream: Box<dyn std::io::Read + Send>,
    last_write: &std::sync::Mutex<Duration>,
    elapsed: &(dyn Fn() -> Duration + Send + Sync),
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    tail: Option<&child_reason::Tail>,
) {
    let mut chunk = vec![0u8; DRAIN_CHUNK];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if let Some(tail) = tail {
                    child_reason::keep_tail(tail, &chunk[..read]);
                }
                if let Ok(mut last_write) = last_write.lock()
                    && elapsed().saturating_sub(*last_write)
                        >= Duration::from_millis(ACTIVITY_WRITE_MS)
                {
                    *last_write = elapsed();
                    note_child_activity(store, row_id, clock);
                }
            }
            Err(_) => break,
        }
    }
}

/// Reads of a run row before its result is left to a later round.
const SETTLE_TRIES: u32 = 8;

/// How long the watcher waits for one pipe reader after the turn's root
/// exited. A reader still draining then (a descendant that outlived the
/// turn still holds the pipe) is detached instead of holding the
/// watcher forever; it ends on its own when the pipes close.
const READER_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Wait for the pipe readers up to the timeout each. Finished readers
/// are joined; the rest are detached by dropping their handles, so a
/// descendant that inherited the pipes and outlives the turn can no
/// longer hold the watcher forever. Detached readers keep draining
/// until the pipes close; the descendants themselves stay alive until
/// the runner stops and ends their tree.
fn join_readers(
    out_thread: std::io::Result<std::thread::JoinHandle<()>>,
    err_thread: std::io::Result<std::thread::JoinHandle<()>>,
    done: &std::sync::mpsc::Receiver<()>,
) {
    let expected = usize::from(out_thread.is_ok()) + usize::from(err_thread.is_ok());
    for _ in 0..expected {
        if done.recv_timeout(READER_JOIN_TIMEOUT).is_err() {
            break;
        }
    }
    for thread in [out_thread, err_thread].into_iter().flatten() {
        if thread.is_finished() {
            let _ = thread.join();
        }
        // Else detached: draining ends when the pipes close, but the
        // watcher must not wait for a descendant the close did not reach.
    }
}

pub(super) fn watch_child(
    watch: WatchRequest,
    handle: wefton_execution_ports::process::ChildHandle,
) -> bool {
    let tree = handle.tree;
    let out_store = watch.store.clone();
    let out_row = watch.row_id.clone();
    let err_store = watch.store.clone();
    let err_row = watch.row_id.clone();
    let last_write = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let elapsed: Arc<dyn Fn() -> Duration + Send + Sync> = Arc::from(watch.clock.elapsed_origin());
    let out_elapsed = elapsed.clone();
    let out_clock = watch.clock.clone();
    let err_clock = watch.clock.clone();
    let out_last_write = last_write.clone();
    let (reader_done_tx, reader_done_rx) = std::sync::mpsc::channel::<()>();
    let out_done = reader_done_tx.clone();
    let out_thread = std::thread::Builder::new().spawn(move || {
        drain_stream(
            out_store.store(),
            &out_row,
            handle.stdout,
            &out_last_write,
            out_elapsed.as_ref(),
            out_clock.as_ref(),
            None,
        );
        let _ = out_done.send(());
    });
    let err_tail = child_reason::Tail::default();
    let err_keep = err_tail.clone();
    let err_done = reader_done_tx.clone();
    let err_thread = std::thread::Builder::new().spawn(move || {
        drain_stream(
            err_store.store(),
            &err_row,
            handle.stderr,
            &last_write,
            elapsed.as_ref(),
            err_clock.as_ref(),
            Some(&err_keep),
        );
        let _ = err_done.send(());
    });
    drop(reader_done_tx);

    let exit = loop {
        let deadline = wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "runner-wake-wait".into(),
            phase: "session_run".into(),
            remaining_ms: 250,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        };
        match watch.process.wait_exit(&tree, &deadline) {
            Ok(Some(exit)) => break Some(exit),
            Ok(None) => continue,
            // Another caller held the records during this wait: ask again.
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "root_wait_unavailable") =>
                {}
            Err(_) => {
                // Nobody else watches this child: its end is still owed.
                // The wait itself failed, so the tree may still run: wait
                // for its natural exit without ending it, or work of an
                // agent that is still running would be ended too early. A
                // descendant holding the pipes can no longer hold the
                // readers below forever: the join is bounded.
                close_child(
                    watch.process.as_ref(),
                    &tree,
                    "wake_wait_failed",
                    wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
                );
                break None;
            }
        }
    };
    let Some(exit) = exit else {
        join_readers(out_thread, err_thread, &reader_done_rx);
        return false;
    };

    // The child is gone: it no longer counts as live work for this runner,
    // but the tree stays listed so stopping the runner still terminates
    // leftover descendants through the same handle.
    if let Ok(mut trees) = watch.trees.lock() {
        for (live, exited) in trees.iter_mut() {
            if live.tree_id == tree.tree_id && live.root_pid == tree.root_pid {
                *exited = true;
            }
        }
    }
    let store = watch.store.store();
    #[cfg(feature = "stall-zero-b")]
    let may_release =
        !watch.typed_liveness || dispatch::settle_exited_wake(&watch, exit.exit_code == Some(0));
    #[cfg(not(feature = "stall-zero-b"))]
    let may_release = true;
    let stopped_by_us =
        exit.exit_code != Some(0) && watch.stopping.load(std::sync::atomic::Ordering::SeqCst);
    // Descendants can retain the pipes long after root exit. Settle first.
    // The pipe readers still note activity on the same row, so a settle that
    // loses that race reads the row again: a result dropped here would leave
    // the refused turn unrecorded.
    let mut settled = None;
    let mut conflicts = 0;
    for _ in 0..SETTLE_TRIES {
        let Ok(Some(row)) = store.get(COLL_RUNNING, &watch.row_id) else {
            break;
        };
        if text_field(&row, "run_id").as_deref() != Some(watch.run_id.as_str())
            || field_pid(&row, "pid") != Some(tree.root_pid)
        {
            break;
        }
        if stopped_by_us && let Ok(store) = watch.store.project_store(&watch.project_id) {
            let _ = wefton_messages::tasks_messages::route_owner::note_runner_stop(
                store,
                &watch.project_id,
                &row,
            );
        }
        if !may_release {
            break;
        }
        match super::super::interrupted::settle_before_release(
            watch.store.clone(),
            watch.clock.clone(),
            &watch.project_id,
            &row,
            |outcome| {
                use wefton_messages::tasks_messages::recovery_ops::InterruptedMessage;
                let end = turn_end::classify_exit(exit.exit_code);
                if !stopped_by_us
                    && !watch.typed_liveness
                    && !matches!(
                        outcome,
                        Some(
                            InterruptedMessage::OtherOwner
                                | InterruptedMessage::EarlyEnd
                                | InterruptedMessage::Settled
                        )
                    )
                {
                    if mid_turn_disk_sentence(&watch).is_some() {
                        // The disk hit its floor mid-turn: pause without
                        // counting a broken try, and release any running
                        // request back to Queued before clearing the wake.
                        if end != TurnEnd::Completed
                            && wefton_feature_ports::request::load(
                                watch.store.project_store(&watch.project_id)?,
                                &watch.done.message_id,
                            )?
                            .is_some_and(|row| row.state == wefton_contracts::request::State::Runs)
                        {
                            let now =
                                wefton_state_ports::stall_zero_results::epoch_ms(watch.clock.now());
                            wake_event(&watch, wefton_contracts::request::Event::Released, now)?;
                        }
                    } else if matches!(end, TurnEnd::SentFailed | TurnEnd::SentUnknown) {
                        let cause = child_reason::reason_of(&err_tail).unwrap_or_else(|| {
                            if end == TurnEnd::SentUnknown {
                                "turn_process_gone".into()
                            } else {
                                "session_failed".into()
                            }
                        });
                        let now =
                            wefton_state_ports::stall_zero_results::epoch_ms(watch.clock.now());
                        wake_event(&watch, wefton_contracts::request::Event::Broken(cause), now)?;
                    }
                }
                Ok(())
            },
        ) {
            Ok(outcome) => {
                settled = Some(outcome);
                break;
            }
            Err(error) if error.code == ErrorCode::Conflict => conflicts += 1,
            Err(error) => {
                wefton_foundation::eprintln_clean!("wake settlement failed: {:?}", error);
                break;
            }
        }
    }
    if conflicts == SETTLE_TRIES {
        let run = wefton_contracts::outside_text::OutsideText::new(&watch.run_id).plain_for_person(
            &wefton_foundation::redact::held_value_registry(),
            wefton_contracts::outside_text::PersonStyle::OneLine,
            128,
        );
        wefton_foundation::eprintln_clean!(
            "wake settlement conflicts exhausted for run {run}; recovery will retry next round / 喚醒結算衝突已達重試上限（執行 {run}）；下一輪會重試復原"
        );
    }
    join_readers(out_thread, err_thread, &reader_done_rx);
    // Readers still draining were detached by the bounded join above; the
    // descendants holding their pipes stay alive until the runner stops.
    // A draining close confirms the natural exit and drops the tree from
    // the list, like before.
    if close_child(
        watch.process.as_ref(),
        &tree,
        "wake_finished",
        wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
    ) && let Ok(mut trees) = watch.trees.lock()
    {
        trees.retain(|(held, _)| held != &tree);
    }
    let done_info = ChildDone {
        agent_id: watch.done.agent_id.clone(),
        message_id: watch.done.message_id.clone(),
        sender: watch.done.sender.clone(),
        end: turn_end::classify_exit(exit.exit_code),
        reason: child_reason::reason_of(&err_tail),
        refused_for_good: child_reason::is_final(&err_tail),
    };
    if !watch.typed_liveness
        && !stopped_by_us
        && let Some(outcome) = settled
    {
        settle_child_result(&watch, &done_info, outcome);
    }
    true
}

pub(super) const NOT_SENT_NOTICE_AFTER: u64 = 3;
const NOT_SENT_PAUSE_MS: u64 = 10_000;
const NOT_SENT_PAUSE_MAX_MS: u64 = 300_000;
/// The same known configuration refusal twice: the next try
/// waits for a change, and at the latest this long (a window may have reset).
pub(super) const NOT_SENT_SAME_LIMIT: u64 = 2;
const NOT_SENT_CHANGE_MAX_MS: u64 = 3_600_000;

/// The reason code of a refusal where it names one, else its words.
fn refusal_key(cause: &str) -> &str {
    cause.split_once("reason=").map_or(cause, |(_, rest)| {
        rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or(rest)
    })
}

/// When a refusal names the time its hold ends, the next try is not put off
/// past it.
fn held_until_ms(cause: &str) -> Option<u64> {
    let stamp = ["pacing waits until ", ", reset "]
        .iter()
        .find_map(|marker| cause.split_once(marker))?
        .1
        .split_whitespace()
        .next()?;
    let time = wefton_foundation::runtime_time::parse_iso_time(stamp)?;
    u64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// Only established repair conditions warrant waiting for a change. A new
/// backend code, or a missing code, is no evidence of a configuration fault.
fn passes_by_itself(cause: &str) -> bool {
    !matches!(
        machine_code(cause).unwrap_or_else(|| reason_code(cause)),
        // The sandbox needs installation or an explicit grant.
        "sandbox_setup_required" | "sandbox_seccomp_unavailable"
        | "bubblewrap_setuid_unsupported" | "scope_denied" | "EUNSAFE"
        // A different binding or executable must be admitted.
        | "linux_launch_binding_changed" | "runtime_identity_changed"
        | "runtime_open_binding_mismatch" | "runtime_manifest_version_mismatch"
        | "runtime_manifest_digest_mismatch" | "image_digest_mismatch"
        // The selected runtime, model or version fails admission.
        | "model_retirement_hold" | "launch_blocked" | "selected_launch_unverified" | "runtime_version_revoked"
        | "runtime_not_admitted" | "runtime_unsigned_confirmation_required"
        | "runtime_binary_changed" | "runtime_signed_entry_missing"
        | "runtime_version_line_unmatched" | "runtime_version_downgrade"
        // The owner needs to sign in or repair permissions.
        | "linux_login_bad_permissions" | "linux_muse_login_required"
        | "linux_login_sign_in_again" | "community_login_mount_invalid"
        | "runtime_sign_in_required" | "runtime_authentication_required" | "sign_in_required"
    )
}

/// One schedule for every retryable refusal, including an absent lease
/// and an unreachable renewal service. Neither needs a configuration change.
pub(super) fn not_sent_pause_ms(cause: &str, tries: u64) -> u64 {
    if !passes_by_itself(cause) {
        return if tries >= NOT_SENT_SAME_LIMIT {
            NOT_SENT_CHANGE_MAX_MS
        } else {
            0
        };
    }
    match tries {
        1 => NOT_SENT_PAUSE_MS,
        2 => 30_000,
        3 => 60_000,
        4 => 120_000,
        _ => NOT_SENT_PAUSE_MAX_MS,
    }
}

/// Extract the whole reason code token from a refusal string.
fn reason_code(cause: &str) -> &str {
    code_after(cause, "reason=")
        .unwrap_or_else(|| cause.split_ascii_whitespace().next().unwrap_or_default())
}

/// Extract the whole machine code token (`machine_code=...`) when present.
fn machine_code(cause: &str) -> Option<&str> {
    code_after(cause, "machine_code=")
}

fn code_after<'a>(cause: &'a str, key: &str) -> Option<&'a str> {
    cause.split_ascii_whitespace().find_map(|part| {
        part.trim_start_matches('(')
            .strip_prefix(key)
            .map(|code| code.trim_end_matches(')'))
    })
}

/// The live inputs that a settings change or a home open/close can change.
pub(in crate::runner_svc) fn configuration_seen(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
) -> (Option<JsonValue>, Vec<(Option<String>, String)>) {
    let policy = state
        .store()
        .get("projects", project)
        .ok()
        .flatten()
        .and_then(|mut row| row.fields.remove("policy"));
    let openings = || {
        use wefton_state_ports::filesystem::AcquisitionRequest;
        let filesystem = state.filesystem();
        let root = filesystem.bound_data_root().ok()?;
        let identity = filesystem.checked_path(&root, false).ok()?.identity()?;
        let boundary = filesystem
            .acquire(&AcquisitionRequest {
                registered_source: root,
                authorized_identity: identity,
            })
            .ok()?;
        let bytes = boundary
            .read_bounded(
                std::path::Path::new(wefton_foundation::data_layout::HOME_OPENINGS_FILE),
                2 * 1024 * 1024,
            )
            .ok()?;
        serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).ok()
    };
    let mut paths = openings()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row["project"].as_str() == Some(project))
        .filter_map(|row| {
            Some((
                row["task"].as_str().map(str::to_owned),
                row["path"].as_str()?.to_owned(),
            ))
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();
    paths.dedup();
    (policy, paths)
}

pub(super) fn changed_signature(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    agent: &str,
    before: Option<&str>,
) -> Option<String> {
    let before = before?;
    let current = wait_signature(state, project, agent);
    (current != before).then_some(current)
}

/// What a refused try depends on: the project's settings, the agent's choice,
/// holds, lifts and usage readings. While it reads the same, another try would
/// be refused the same way.
pub(super) fn wait_signature(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    agent_id: &str,
) -> String {
    let mut seen = format!("{:?}", configuration_seen(state, project_id));
    let mut take = |store: &dyn wefton_state_ports::store::StorePort| {
        for (collection, id, keys) in [
            (
                COLL_AGENTS,
                agent_id,
                (&[
                    "runtimePluginId",
                    "modelId",
                    "effort",
                    "paused",
                    // A set-model repair re-arms by itself.
                    "modelSelection",
                ][..]),
            ),
            // A catalog sync re-arms by itself.
            ("model-policy", "policy", &["catalog"][..]),
        ] {
            if let Ok(Some(row)) = store.get(collection, id) {
                for key in keys {
                    seen.push_str(&format!("{key}={:?};", row.fields.get(*key)));
                }
            }
        }
        for collection in [
            "runtime-holds",
            "pacing-lifts",
            "usage-read-bindings",
            // A fresh probe re-arms by itself.
            "runtime-probes",
        ] {
            for row in store.list(collection, &|_| true).unwrap_or_default() {
                seen.push_str(&format!("{collection}/{}@{};", row.id, row.version));
            }
        }
    };
    take(state.store());
    if let Ok(store) = state.project_store(project_id) {
        take(store);
    }
    seen.push_str(&registry_seen(state.filesystem()));
    wefton_foundation::sha256_hex::sha256_hex(seen.as_bytes())
}

/// Registry and admission files are what maintenance rewrites; their
/// stat fingerprint (link count plus modification time) joins the wait
/// signature, fail-soft like every read here. A rewrite moves the
/// modification time even when the bytes are unchanged, so it re-arms;
/// missing files still flip the signature when they appear.
pub(super) fn registry_seen(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> String {
    let mut seen = String::new();
    let Ok(root) = filesystem.bound_data_root() else {
        return seen;
    };
    for name in ["runtimes/registry.json", "runtimes/local-admissions.json"] {
        match filesystem.entry_stat(&root.join(name)) {
            Ok(stat) => {
                let nanos = stat
                    .modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default();
                seen.push_str(&format!("{name}={}@{};", stat.link_count, nanos));
            }
            Err(_) => seen.push_str(&format!("{name}=missing;")),
        }
    }
    seen
}

/// The run of a refused try keeps why it was refused, not only that its
/// process is gone.
fn keep_refusal_on_run(watch: &WatchRequest, done: &ChildDone, reason: &str) {
    let Ok(store) = watch.store.project_store(&watch.project_id) else {
        return;
    };
    let rows = store
        .list("runs", &|row| {
            text_field(row, "requestMessageId").as_deref() == Some(done.message_id.as_str())
                && text_field(row, "endReason").as_deref() == Some("turn_process_gone")
        })
        .unwrap_or_default();
    for row in rows {
        let _ = store.update("runs", &row.id, Some(row.version), &mut |run| {
            run.fields
                .insert("endReason".into(), JsonValue::String(reason.to_string()));
            Ok(None)
        });
    }
}
/// Nothing reached the model and the message is still queued, so its run is
/// queued too: whatever held it (a quota hold, a missing sign-in) ends, and the
/// same run starts by itself. A run left `interrupted` is never started again.
fn wake_event(
    watch: &WatchRequest,
    event: wefton_contracts::request::Event,
    now: u64,
) -> Result<(), WeftonError> {
    let store = watch.store.project_store(&watch.project_id)?;
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &watch.project_id)?;
    if let Some(row) = store.get(COLL_MESSAGES, &watch.done.message_id)?
        && text_field(&row, "delivery_state").as_deref() == Some("QUEUED")
    {
        let mut writes = Vec::new();
        let request = wefton_messages::request::commit_with_worktree(
            store,
            watch.store.root_store(),
            &lock,
            &row,
            event,
            now,
            &mut writes,
        )?;
        if !writes.is_empty() {
            if request.state == wefton_contracts::request::State::Stopped {
                use wefton_state_ports::store::{AuditedChange, InsertRecord};
                let id = format!("{}:{}", watch.project_id, request.agent_id);
                let fields = waiting_fields(
                    &watch.project_id,
                    &request.agent_id,
                    &row,
                    WaitingReason::MessageFailed,
                    wefton_contracts::request::words(&request, None, None, None),
                    None,
                );
                writes.push(match store.get(COLL_WAITING, &id)? {
                    Some(mut record) => {
                        record.fields = fields;
                        AuditedChange::Replace {
                            collection: COLL_WAITING.into(),
                            record,
                        }
                    }
                    None => AuditedChange::Insert {
                        collection: COLL_WAITING.into(),
                        record: InsertRecord { id, fields },
                    },
                });
            }
            store.commit_batch(&writes)?;
        }
    }
    lock.release()
}

/// Refusals in a row for a message whose run could not send anything.
pub(super) const COLL_WAKE_PAUSES: &str = "runner-wake-pauses";

/// The sentence for a turn the disk stopped mid-way: the same floor sentence
/// the pre-turn gate reads, plus the promise that the turn goes on by itself.
/// State, not words: a failed turn with the disk at its floor pauses whatever
/// the child said, because the next round would not start it either.
fn mid_turn_disk_sentence(watch: &WatchRequest) -> Option<String> {
    use wefton_policy_rules::disk_guard::{DiskLevel, disk_level, disk_message};
    let (total, free) = watch.store.filesystem().disk_space(&watch.data_dir).ok()?;
    if total == 0 || free > total {
        return None;
    }
    // A turn already ran. Keep the default floor for classifying its exit
    // if the project read fails, without silently trusting that fallback.
    let limits = super::project_retention_limits(watch.store.as_ref(), &watch.project_id)
        .unwrap_or_else(|| {
            wefton_foundation::eprintln_clean!(
                "Cannot read project disk limits. Checking the failed turn against defaults. / 無法讀取專案磁碟限制，使用預設值檢查失敗的回合。"
            );
            JsonValue::Object(BTreeMap::new())
        });
    if !matches!(disk_level(total, free, &limits), DiskLevel::Floor) {
        return None;
    }
    Some(format!(
        "{} — the turn goes on by itself when there is room / 磁碟有空間後回合會自動繼續",
        disk_message(DiskLevel::Floor, free, total, &watch.data_dir, &limits)
    ))
}

fn settle_child_result(
    watch: &WatchRequest,
    done: &ChildDone,
    outcome: Option<wefton_messages::tasks_messages::recovery_ops::InterruptedMessage>,
) {
    use wefton_messages::tasks_messages::recovery_ops::InterruptedMessage;
    if outcome == Some(InterruptedMessage::OtherOwner) {
        return;
    }
    let store = watch.store.store();
    let message = match store.get(COLL_MESSAGES, &done.message_id) {
        Ok(Some(row)) => row,
        Ok(None) => return,
        Err(error) => {
            wefton_foundation::eprintln_clean!("cannot read wake request: {:?}", error);
            return;
        }
    };
    if done.end == TurnEnd::Completed
        || text_field(&message, "delivery_state").as_deref() != Some("QUEUED")
    {
        return;
    }
    // Never release or count a wake failure for a request already `Held`
    // (e.g., `sign_in_required` committed atomically at start gate or early end).
    if let Ok(Some(req)) = wefton_feature_ports::request::load(store, &done.message_id)
        && req.state == wefton_contracts::request::State::Held
    {
        if req
            .hold
            .as_ref()
            .is_some_and(|h| h.cause == "sign_in_required")
        {
            let rt = store
                .get(COLL_AGENTS, &done.agent_id)
                .ok()
                .flatten()
                .and_then(|agent| text_field(&agent, "runtimePluginId"));
            let cmd = rt
                .as_deref()
                .and_then(wefton_contracts::runtime_list::aliases::login_command)
                .unwrap_or("wefton login codex");
            let _ = record_waiting(
                store,
                &watch.project_id,
                &done.agent_id,
                &message,
                WaitingReason::SignInRequired,
                format!("Sign in with: {cmd}"),
                None,
            );
        }
        return;
    }
    // The disk filled up during the turn: pause, don't count. The work in
    // the folder stays (nothing here reaps it), the message stays QUEUED,
    // and the next round starts the turn again once its pre-turn gate sees
    // room; that round also retriggers cleaning and the leader notice while
    // the disk is still at its floor.
    if let Some(sentence) = mid_turn_disk_sentence(watch) {
        let _ = record_waiting(
            store,
            &watch.project_id,
            &done.agent_id,
            &message,
            WaitingReason::LowDisk,
            sentence,
            None,
        );
        return;
    }
    let now = watch
        .clock
        .now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    if done.end == TurnEnd::NotSent
        && done
            .reason
            .as_deref()
            .is_some_and(|reason| refusal_key(reason) == wefton_state_ports::effects::SUSPENDED)
    {
        if let Err(error) = wake_event(watch, wefton_contracts::request::Event::Released, now) {
            wefton_foundation::eprintln_clean!("wake release failed: {:?}", error);
        }
        return;
    }
    if outcome == Some(InterruptedMessage::EarlyEnd) {
        note_not_sent(watch, done, &message, now);
        return;
    }
    let refused = done.end == TurnEnd::NotSent && done.refused_for_good;
    // A boundary refusal is known to precede transport even when recovery had
    // to return the routed message to QUEUED. Use the waiting-turn notice.
    let boundary_refused = done
        .reason
        .as_deref()
        .is_some_and(child_reason::filesystem_refusal);
    if done.end == TurnEnd::NotSent
        && (boundary_refused || !matches!(outcome, Some(InterruptedMessage::Requeued)))
    {
        if let Some(reason) = &done.reason {
            keep_refusal_on_run(watch, done, reason);
        }
        if refused {
            settle_failure(watch, done, now, true);
            return;
        }
        if let Err(error) = wake_event(watch, wefton_contracts::request::Event::Released, now) {
            wefton_foundation::eprintln_clean!("wake release failed: {:?}", error);
            return;
        }
        note_not_sent(watch, done, &message, now);
        return;
    }
    if done.end == TurnEnd::NotSent {
        settle_failure(watch, done, now, false);
    }
}

/// Count a failure and, at the configured limit, mark the message FAILED and tell its sender.
/// A refusal that no try changes (`refused`) ends the message at once.
fn settle_failure(watch: &WatchRequest, done: &ChildDone, now: u64, refused: bool) {
    let store = watch.store.store();
    if let Ok(Some(pause)) = store.get(COLL_WAKE_PAUSES, &done.message_id) {
        let _ = store.delete(COLL_WAKE_PAUSES, &done.message_id, Some(pause.version));
    }
    let record = store
        .get(COLL_WAKE_FAILURES, &done.message_id)
        .ok()
        .flatten();
    let count = record
        .as_ref()
        .map(|record| u64_field(record, "count", 0))
        .unwrap_or(0)
        .saturating_add(1)
        .min(u64::from(u32::MAX));
    let episode = record
        .as_ref()
        .map(|record| u64_field(record, "episode_ms", now))
        .unwrap_or(now);
    let mut fields = BTreeMap::from([(
        "project_id".to_string(),
        JsonValue::String(watch.project_id.clone()),
    )]);
    for (key, value) in [("count", count), ("episode_ms", episode)] {
        fields.insert(key.into(), JsonValue::Number(JsonNumber::Unsigned(value)));
    }
    // Kept so that a later round can finish marking and telling the sender.
    for (key, value) in [
        ("agent_id", Some(done.agent_id.clone())),
        ("sender", Some(done.sender.clone())),
        ("error", done.reason.clone()),
    ] {
        if let Some(value) = value {
            fields.insert(key.into(), JsonValue::String(value));
        }
    }
    if done.end == TurnEnd::SentUnknown {
        fields.insert("end_unknown".into(), JsonValue::Bool(true));
    }
    if refused {
        fields.insert("refused".into(), JsonValue::Bool(true));
    }
    let wrote = put_record(store, COLL_WAKE_FAILURES, &done.message_id, record, fields);
    let limit = watch.failure_limit;
    if !wrote || (!refused && count < limit) {
        return;
    }
    let _ = fail_message(
        store,
        watch.clock.as_ref(),
        &watch.project_id,
        &done.message_id,
        limit,
    );
}

fn put_record(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    id: &str,
    existing: Option<StoredRecord>,
    fields: BTreeMap<String, JsonValue>,
) -> bool {
    match existing {
        Some(record) => store
            .update(collection, id, Some(record.version), &mut |current| {
                current.fields = fields.clone();
                Ok(Some(current.clone()))
            })
            .is_ok(),
        None => store
            .insert(
                collection,
                &wefton_state_ports::store::InsertRecord {
                    id: id.to_string(),
                    fields,
                },
            )
            .is_ok(),
    }
}

/// The words for a turn that waits because another one holds its sign-in,
/// from a refusal that names the holder.
fn sign_in_wait(cause: &str) -> Option<String> {
    let rest = cause.split_once("linux_login_lock_busy holder=")?.1;
    let (holder, rest) = rest.split_once(" since=")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let since = digits.parse::<u64>().ok()?;
    let since = iso_from_time(UNIX_EPOCH.checked_add(std::time::Duration::from_secs(since))?)?;
    Some(format!(
        "waits for the other turn on the same sign-in (agent {holder}, since {since}) / 等待使用同一個登入的另一個回合（代理 {holder}，自 {since}）"
    ))
}

pub(super) fn retry_words(cause: &str, until: u64) -> String {
    let Some(at) = UNIX_EPOCH
        .checked_add(Duration::from_millis(until))
        .and_then(iso_from_time)
    else {
        return cause.to_owned();
    };
    format!(
        "The turn could not start. The message is queued for automatic retry at {at}. / 回合無法開始，訊息仍在佇列，將於 {at} 自動重試。 {cause}"
    )
}

/// Nothing reached the model: the refusal is shown, nothing is counted, and a
/// refusal that repeats waits longer each time.
fn note_not_sent(watch: &WatchRequest, done: &ChildDone, message: &StoredRecord, now: u64) {
    let store = watch.store.store();
    let record = store.get(COLL_WAKE_PAUSES, &done.message_id).ok().flatten();
    let cause = done
        .reason
        .clone()
        .unwrap_or_else(|| "the turn could not start / 回合無法開始".to_string());
    let tries = record
        .as_ref()
        .filter(|record| {
            text_field(record, "cause").is_some_and(|before| {
                (passes_by_itself(&before) && passes_by_itself(&cause))
                    || (refusal_key(&before) == refusal_key(&cause)
                        && machine_code(&before) == machine_code(&cause))
            })
        })
        .map(|record| u64_field(record, "tries", 0))
        .unwrap_or(0)
        .saturating_add(1);
    let waits = tries >= NOT_SENT_SAME_LIMIT && !passes_by_itself(&cause);
    let pause = not_sent_pause_ms(&cause, tries);
    let pause = match held_until_ms(&cause) {
        Some(until) => pause.min(until.saturating_sub(now).max(NOT_SENT_PAUSE_MS)),
        None => pause,
    };
    let until = now.saturating_add(pause);
    let display = if tries >= NOT_SENT_NOTICE_AFTER && !waits {
        retry_words(&cause, until)
    } else if let Some(holder) = sign_in_wait(&cause) {
        format!("{holder} — {cause}")
    } else {
        format!(
            "the wake of message {} was refused before any turn was sent; the message stays queued / 訊息 {} 的喚醒在送出回合前被拒絕，訊息仍在佇列中 — {cause}",
            done.message_id, done.message_id
        )
    };
    let mut fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(watch.project_id.clone()),
        ),
        (
            "agent_id".to_string(),
            JsonValue::String(done.agent_id.clone()),
        ),
        ("cause".to_string(), JsonValue::String(cause.clone())),
    ]);
    // When this wait began: a later one is a new episode and is told again.
    let since = record
        .as_ref()
        .map_or(now, |record| u64_field(record, "since_ms", now));
    fields.insert(
        "since_ms".into(),
        JsonValue::Number(JsonNumber::Unsigned(since)),
    );
    if waits {
        fields.insert(
            "signature".into(),
            JsonValue::String(wait_signature(
                watch.store.as_ref(),
                &watch.project_id,
                &done.agent_id,
            )),
        );
    }
    for (key, value) in [("tries", tries), ("retry_after_ms", until)] {
        fields.insert(key.into(), JsonValue::Number(JsonNumber::Unsigned(value)));
    }
    // Publish the deadline only after the pause that controls the retry.
    // If status writing fails, the next round rebuilds it from that pause.
    if put_record(store, COLL_WAKE_PAUSES, &done.message_id, record, fields) {
        let _ = record_waiting(
            store,
            &watch.project_id,
            &done.agent_id,
            message,
            WaitingReason::SpawnFailed,
            display,
            Some((now, until)),
        );
    }
}

impl ChildDone {
    /// How the message came to its end, in both languages.
    fn ended(&self, times: u64) -> (String, String) {
        if self.refused_for_good {
            (
                "was refused before anything was sent and is not tried again by itself; change the project first".into(),
                "在送出任何內容前被拒絕，不會自動重試；請先修改專案".into(),
            )
        } else {
            (
                format!("failed {times} time(s)"),
                format!("連續失敗 {times} 次"),
            )
        }
    }
}

/// Mark a message FAILED, tell its sender, then forget the failure record. Each
/// step can be repeated, so a crash or a refused write between two of them is
/// finished by a later round. A message that left QUEUED for another state
/// (withdrawn, acknowledged) is left as it is and nothing is said.
pub(super) fn fail_message(
    store: &dyn wefton_state_ports::store::StorePort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    project_id: &str,
    message_id: &str,
    failure_limit: u64,
) -> Result<(), WeftonError> {
    let Some(failure) = store.get(COLL_WAKE_FAILURES, message_id)? else {
        return Ok(());
    };
    let forget = || {
        store
            .delete(COLL_WAKE_FAILURES, message_id, Some(failure.version))
            .map(|_| ())
    };
    if failure.fields.contains_key("route_attempt") {
        // The route batch applies the limit when it counts the attempt.
        if text_field(&failure, "error").as_deref()
            != Some(wefton_messages::tasks_messages::route_owner::START_FAILED)
        {
            return Ok(());
        }
        // The batch published the notices. A retry may have already spent
        // this row and begun a new episode.
        let _lock =
            wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project_id)?;
        return if store.get(COLL_WAKE_FAILURES, message_id)?.as_ref() == Some(&failure) {
            forget()
        } else {
            Ok(())
        };
    }
    // Retry changes the message under this same lock. Keep the failed mark
    // and its queued run together with respect to that change; after a crash,
    // the still-present failure row resumes the unfinished work.
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project_id)?;
    if store.get(COLL_WAKE_FAILURES, message_id)?.as_ref() != Some(&failure) {
        return Ok(());
    }
    let times = u64_field(&failure, "count", 0);
    let refused = bool_field(&failure, "refused");
    let ready = refused || times >= failure_limit;
    let Some(message) = store.get(COLL_MESSAGES, message_id)? else {
        return forget();
    };
    let state = text_field(&message, "delivery_state");
    if let Some(request) = wefton_feature_ports::request::load(store, message_id)? {
        if request.state == wefton_contracts::request::State::Stopped
            && request.stop == Some(wefton_contracts::request::Stop::Refusal)
            && state.as_deref() == Some("FAILED")
            && bool_field(&message, "wake_failed")
        {
            // Resume the notice work below after an interrupted settlement.
        } else if request.state != wefton_contracts::request::State::Queued
            || state.as_deref() != Some("QUEUED")
        {
            return forget();
        } else {
            if !ready {
                return Ok(());
            }
            let reason = text_field(&failure, "error").unwrap_or_else(|| "wake_failed".into());
            let mut changes = Vec::new();
            wefton_messages::request::commit_request(
                store,
                &lock,
                &message,
                wefton_contracts::request::Event::Refused(reason),
                wefton_state_ports::stall_zero_results::epoch_ms(clock.now()),
                &mut changes,
            )?;
            // Keep the journal until the idempotent blocker and waiting writes finish.
            changes.retain(|change| !matches!(change, wefton_state_ports::store::AuditedChange::Delete { collection, id, .. } if collection == COLL_WAKE_FAILURES && id == message_id));
            store.commit_batch(&changes)?;
            lock.release()?;
            return fail_message(store, clock, project_id, message_id, failure_limit);
        }
    }
    let ours = bool_field(&message, "wake_failed");
    // A later turn reached a terminal outcome. Its old start failures
    // no longer belong to a future retry of this message, at any count.
    if matches!(
        state.as_deref(),
        Some("ACKNOWLEDGED" | "WITHDRAWN" | "EXPIRED")
    ) || state.as_deref() == Some("FAILED") && !ours
    {
        return forget();
    }
    // A limit raised since the last round may leave a settlement already
    // in progress. Resume it only while the message still carries our
    // FAILED mark (a retry may have spent it).
    if !(ready || state.as_deref() == Some("FAILED") && ours) {
        return Ok(());
    }
    match state.as_deref() {
        Some("QUEUED") => {
            store.update(
                COLL_MESSAGES,
                message_id,
                Some(message.version),
                &mut |current| {
                    current
                        .fields
                        .insert("delivery_state".into(), JsonValue::String("FAILED".into()));
                    current
                        .fields
                        .insert("wake_failed".into(), JsonValue::Bool(true));
                    Ok(Some(current.clone()))
                },
            )?;
        }
        Some("FAILED") if ours => {}
        _ => return forget(),
    }
    let agent = text_field(&message, "to").unwrap_or_default();
    let wefton_state_ports::store::Bounded::Complete(runs) = store.list_bounded(
        "runs",
        &|row| {
            text_field(row, "projectId").as_deref() == Some(project_id)
                && text_field(row, "agentId").as_deref() == Some(agent.as_str())
                && text_field(row, "requestMessageId").as_deref() == Some(message_id)
                && text_field(row, "status").as_deref() == Some("queued")
        },
        32,
        100_000,
    )?
    else {
        return Err(err(
            ErrorCode::LimitExceeded,
            "failed wake run scan reached its limit",
            BTreeMap::new(),
        ));
    };
    for run in runs {
        store.update("runs", &run.id, Some(run.version), &mut |row| {
            row.fields
                .insert("status".into(), JsonValue::String("interrupted".into()));
            row.fields
                .insert("endReason".into(), JsonValue::String("wake_failed".into()));
            Ok(Some(row.clone()))
        })?;
    }
    lock.release()?;
    let mut done = ChildDone {
        agent_id: text_field(&failure, "agent_id")
            .or_else(|| text_field(&message, "to"))
            .unwrap_or_default(),
        message_id: message_id.to_string(),
        sender: text_field(&failure, "sender")
            .or_else(|| text_field(&message, "from"))
            .unwrap_or_default(),
        end: if bool_field(&failure, "end_unknown") {
            TurnEnd::SentUnknown
        } else {
            TurnEnd::SentFailed
        },
        reason: text_field(&failure, "error"),
        refused_for_good: refused,
    };
    let episode = u64_field(&failure, "episode_ms", 0);
    let first = format!("wake-failed:{message_id}:{episode}");
    blocker_to_sender(store, clock, project_id, &done, &first, times)?;
    if refused
        && let Some(leader) = wefton_state_ports::leader_inbox::leader_of_record(store, project_id)?
        && done.sender.strip_prefix("agent:").unwrap_or(&done.sender) != leader
    {
        // The project has to be changed: the leader hears it too, once.
        let sender = std::mem::replace(&mut done.sender, leader);
        blocker_to_sender(
            store,
            clock,
            project_id,
            &done,
            &format!("{first}:leader"),
            times,
        )?;
        done.sender = sender;
    }
    let (ended_en, ended_zh) = done.ended(times);
    let retry = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
        .arg(&done.message_id);
    record_waiting(
        store,
        project_id,
        &done.agent_id,
        &message,
        WaitingReason::MessageFailed,
        format!(
            "message {} {ended_en}; marked FAILED with one BLOCKER to {}{}; retry with: {retry} / 訊息{ended_zh}，已標記並通知發送者；可使用 {retry} 重試",
            done.message_id,
            done.sender,
            done.reason
                .as_ref()
                .map(|reason| format!(" — last error / 最後錯誤: {reason}"))
                .unwrap_or_default(),
        ),
        None,
    )?;
    forget()
}

/// Reservations as well as active routes bar another seat from starting
/// on this task. Their owners remove them only after proving the end.
pub(super) fn occupied(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_contracts::request::Row,
) -> Result<bool, WeftonError> {
    use wefton_feature_ports::required_checks::string;
    use wefton_state_ports::store::Bounded;
    let limit = || {
        err(
            ErrorCode::LimitExceeded,
            "request occupancy scan limit",
            BTreeMap::new(),
        )
    };
    for collection in [
        COLL_RUNNING,
        COLL_STARTING,
        uncertain::COLLECTION,
        "message-route-runs",
    ] {
        let Bounded::Complete(owners) = store.list_bounded(
            collection,
            &|owner| {
                string(&owner.fields, "project_id").is_none_or(|id| id == project)
                    && (collection != "message-route-runs"
                        || string(&owner.fields, "status") == Some("running"))
            },
            1024,
            100_000,
        )?
        else {
            return Err(limit());
        };
        for owner in owners {
            let Some(id) = string(&owner.fields, "message_id") else {
                continue;
            };
            let Some(message) = store.get(COLL_MESSAGES, id)? else {
                continue;
            };
            if collection == "message-route-runs"
                && !matches!(
                    string(&message.fields, "delivery_state"),
                    Some("ROUTED" | "INJECTED")
                )
            {
                continue;
            }
            if id == row.id
                || (row.task_id.is_some()
                    && string(&message.fields, "task_id") == row.task_id.as_deref())
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn redrive_goeson(
    runner: &RunnerService,
    project_id: &str,
    now: u64,
) -> Result<(), WeftonError> {
    use wefton_contracts::request::{Event, Hold, State};
    use wefton_feature_ports::request::{load, open};
    use wefton_state_ports::store::project_lock::ProjectLock;
    let store = runner._state.project_store(project_id)?;
    let rows = open(store, project_id, None)?;
    if rows.is_empty() {
        return Ok(());
    }
    let holds = super::super::idle_exit::current_holds(runner)?;
    for candidate in rows {
        let lock = ProjectLock::acquire(store, project_id)?;
        let Some(row) = load(store, &candidate.id)? else {
            continue;
        };
        if row.terminal() {
            continue;
        }
        let Some(message) = store.get(COLL_MESSAGES, &row.id)? else {
            continue;
        };
        let delivery = text_field(&message, "delivery_state");
        let seat = store.get(COLL_AGENTS, &row.agent_id)?;
        let event = match delivery.as_deref() {
            Some("ACKNOWLEDGED") => Event::Answered,
            Some("WITHDRAWN" | "EXPIRED") => Event::Unwanted,
            _ if row.state == State::Runs => continue,
            _ if seat.is_none() && row.broken_ms.is_none() => continue,
            _ if seat.as_ref().is_none_or(agent_retired) => Event::SeatChanged,
            _ if row.state == State::Stopped => Event::Tick,
            _ => {
                let seat = seat.as_ref().expect("seat checked");
                let sign_in_held = row.state == State::Held
                    && row
                        .hold
                        .as_ref()
                        .is_some_and(|h| h.cause == "sign_in_required");
                let mut clear_sign_in = false;
                let event = if let Some(held) =
                    super::super::seat_hold(runner, project_id, seat, &holds, &Default::default())?
                {
                    Event::Held(Hold {
                        cause: format!("{} ({})", held.class, held.pool),
                        until_ms: held
                            .next_eligible
                            .map(wefton_state_ports::stall_zero_results::epoch_ms),
                    })
                } else if sign_in_held {
                    // Do NOT unhold `sign_in_required` when `seat_hold` is None
                    // until the holder's content fingerprint actually changes
                    // (after `wefton login <vendor>`).
                    let failed_fp = text_field(&message, "loginAuthFp");
                    let rt = text_field(&message, "loginAuthRuntime")
                        .or_else(|| text_field(seat, "runtimePluginId"));
                    let current_fp = runner
                        .sign_in_fingerprint
                        .as_ref()
                        .zip(rt.as_deref())
                        .and_then(|(f, rt)| f(rt));
                    match (&failed_fp, &current_fp) {
                        (_, None) => continue,
                        (Some(failed), Some(now_fp)) if failed == now_fp => continue,
                        _ => {
                            clear_sign_in = true;
                            Event::HoldOver
                        }
                    }
                } else if row.state == State::Held {
                    Event::HoldOver
                } else if row.state == State::Queued && row.broken_ms.is_none() {
                    continue;
                } else if !wefton_messages::request::wanted(store, &message, &row)? {
                    Event::Unwanted
                } else if row.state != State::Waits
                    || delivery.as_deref() != Some("FAILED")
                    || bool_field(seat, "paused")
                    || wefton_feature_ports::request::waiting_for_answer(store, &row)?
                    || occupied(store, project_id, &row)?
                    || super::missing_folder(runner, project_id)?.is_some()
                {
                    continue;
                } else {
                    Event::Tick
                };
                if clear_sign_in {
                    let mut cleaned = message.clone();
                    wefton_messages::request::clear_sign_in_hold_fields(&mut cleaned.fields);
                    let mut writes = Vec::new();
                    wefton_messages::request::commit_request(
                        store,
                        &lock,
                        &cleaned,
                        event,
                        now,
                        &mut writes,
                    )?;
                    let has_msg = writes.iter().any(|w| {
                        matches!(
                            w,
                            wefton_state_ports::store::AuditedChange::Replace { collection, record }
                                if collection == COLL_MESSAGES && record.id == cleaned.id
                        )
                    });
                    if !has_msg {
                        writes.push(wefton_state_ports::store::AuditedChange::Replace {
                            collection: COLL_MESSAGES.into(),
                            record: cleaned,
                        });
                    }
                    store.commit_batch(&writes)?;
                    lock.release()?;
                    continue;
                }
                event
            }
        };
        let mut writes = Vec::new();
        wefton_messages::request::commit_request(store, &lock, &message, event, now, &mut writes)?;
        if !writes.is_empty() {
            store.commit_batch(&writes)?;
        }
        lock.release()?;
    }
    Ok(())
}

/// The agent's waiting row: why its message is not moving, shown by status.
fn record_waiting(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent_id: &str,
    message: &StoredRecord,
    reason: WaitingReason,
    error: String,
    retry: Option<(u64, u64)>,
) -> Result<(), WeftonError> {
    let fields = waiting_fields(project_id, agent_id, message, reason, error, retry);
    let id = format!("{project_id}:{agent_id}");
    match store.get(COLL_WAITING, &id)? {
        Some(record) => {
            store.update(COLL_WAITING, &id, Some(record.version), &mut |current| {
                current.fields = fields.clone();
                Ok(Some(current.clone()))
            })?;
        }
        None => {
            store.insert(
                COLL_WAITING,
                &wefton_state_ports::store::InsertRecord { id, fields },
            )?;
        }
    }
    Ok(())
}

fn waiting_fields(
    project_id: &str,
    agent_id: &str,
    message: &StoredRecord,
    reason: WaitingReason,
    error: String,
    retry: Option<(u64, u64)>,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(project_id.to_string()),
        ),
        (
            "agent_id".to_string(),
            JsonValue::String(agent_id.to_string()),
        ),
        (
            "oldest_seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64_field(message, "seq", u64::MAX))),
        ),
        (
            "reason".to_string(),
            JsonValue::String(waiting_reason_text(&reason).to_string()),
        ),
        ("error".to_string(), JsonValue::String(error)),
    ]);
    if let Some((refused_ms, until_ms)) = retry {
        if until_ms > refused_ms {
            fields.insert(
                "until_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(until_ms)),
            );
        }
        fields.insert(
            "refused_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(refused_ms)),
        );
    }
    fields
}

fn blocker_to_sender(
    store: &dyn wefton_state_ports::store::StorePort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    project_id: &str,
    done: &ChildDone,
    key: &str,
    times: u64,
) -> Result<(), WeftonError> {
    let id = format!(
        "msg_{:.32}",
        wefton_foundation::sha256_hex::sha256_hex(key.as_bytes())
    );
    if store.get(COLL_MESSAGES, &id)?.is_some() {
        return Ok(());
    }
    let now = clock.now();
    let seq = wefton_messages::msg_send::reserve_sequence(store, project_id)?;
    let queued_at = iso_from_time(now).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into());
    let (ended_en, ended_zh) = done.ended(times);
    let mut text = format!(
        "wake: message {} to {} {ended_en} and was marked FAILED / 喚醒：訊息{ended_zh}，已標記為失敗",
        done.message_id, done.agent_id,
    );
    if let Some(reason) = &done.reason {
        text.push_str(&format!(" — last error / 最後錯誤: {reason}"));
    }
    if done.end == TurnEnd::SentUnknown {
        text.push_str(
            "; the last run ended without a result, check whether the work was done before retrying / 最後一次執行沒有回報結果，重試前請先確認工作是否已完成",
        );
    }
    // The failure is final; `message retry` is the way back, as this reader may give it.
    let reader = done.sender.strip_prefix("agent:").unwrap_or(&done.sender);
    let actor = if reader.starts_with("agent_") {
        format!("agent:{reader}")
    } else if reader.contains(':') {
        reader.to_owned()
    } else {
        "human:<name>".to_owned()
    };
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
        .arg(&done.message_id)
        .flag_or_placeholder("actor", &actor, "human:<name>")
        .to_string();
    text.push_str(&format!("; retry with: {command} / 可使用 {command} 重試"));
    let mut body = BTreeMap::new();
    body.insert("kind".into(), JsonValue::String("wake_failed".into()));
    body.insert("text".into(), JsonValue::String(text));
    body.insert(
        "messageId".into(),
        JsonValue::String(done.message_id.clone()),
    );
    let fields = BTreeMap::from([
        ("schema_version".to_string(), JsonValue::String("1".into())),
        ("message_id".to_string(), JsonValue::String(id.clone())),
        (
            "project_id".to_string(),
            JsonValue::String(project_id.to_string()),
        ),
        (
            "from".to_string(),
            JsonValue::String(format!("agent:{}", done.agent_id)),
        ),
        ("to".to_string(), JsonValue::String(done.sender.clone())),
        ("type".to_string(), JsonValue::String("BLOCKER".into())),
        ("body".to_string(), JsonValue::Object(body)),
        (
            "idempotency_key".to_string(),
            JsonValue::String(format!("wake-blocker-{id}")),
        ),
        ("thread_id".to_string(), JsonValue::Null),
        ("correlation_id".to_string(), JsonValue::Null),
        ("priority".to_string(), JsonValue::String("normal".into())),
        ("response_required".to_string(), JsonValue::Bool(false)),
        ("contextPolicy".to_string(), JsonValue::Null),
        (
            "seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(seq)),
        ),
        (
            "delivery_state".to_string(),
            JsonValue::String("QUEUED".into()),
        ),
        ("queued_at".to_string(), JsonValue::String(queued_at)),
        ("outcome".to_string(), JsonValue::Null),
    ]);
    match store.insert(
        COLL_MESSAGES,
        &wefton_state_ports::store::InsertRecord { id, fields },
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn drain_detached(
    handle: wefton_execution_ports::process::ChildHandle,
    done: std::sync::mpsc::Sender<()>,
) {
    std::thread::Builder::new()
        .spawn(move || {
            let _ = std::io::BufReader::new(handle.stdout).bytes().count();
            let _ = std::io::BufReader::new(handle.stderr).bytes().count();
            let _ = done.send(());
        })
        .ok();
}

#[cfg(test)]
mod held_until_tests {
    #[test]
    fn transient_graph_and_window_contention_remain_retryable() {
        for reason in ["service_graph_busy", "window_ledger_busy"] {
            assert!(
                super::passes_by_itself(&format!("refused (reason={reason})")),
                "{reason} must retain the short retry"
            );
        }
    }

    #[test]
    fn passes_by_itself_matches_whole_codes_only() {
        for transient in [
            "agent is busy (reason=agent_busy)",
            "lock held (reason=lock_busy)",
            "timeout (reason=lock_timeout path=locks/x.lock retryable=true)",
            "linux_login_lock_busy holder=w1 since=123",
            "linux_login_renew_unavailable",
            "runtime busy (reason=runtime_busy)",
            "catalogue unavailable (reason=model_catalog_unavailable)",
            "blocked (reason=blocked field=effort)",
            "blocked waiting for login",
            "deadlock detected",
            "clock skew",
            "agent busy, retrying",
            "wake lock held for a moment",
        ] {
            assert!(
                super::passes_by_itself(transient),
                "should pass: {transient}"
            );
        }
        for permanent in [
            "retired (reason=model_retirement_hold failure_class=model_not_found)",
            "blocked (reason=selected_launch_unverified field=effort)",
            "launch refused (reason=launch_blocked)",
        ] {
            assert!(
                !super::passes_by_itself(permanent),
                "must NOT pass: {permanent}"
            );
        }
    }

    #[test]
    fn retained_spawn_refused_with_transient_machine_code_passes_by_itself() {
        assert!(
            super::passes_by_itself(
                "Turn context is unavailable (reason=retained_spawn_refused machine_code=linux_login_lock_busy)"
            ),
            "a login-busy turn parked behind a retained spawn retries by itself"
        );
        assert!(
            !super::passes_by_itself(
                "Turn context is unavailable (reason=retained_spawn_refused machine_code=launch_blocked)"
            ),
            "a permanent machine code still parks"
        );
        assert!(
            super::passes_by_itself("Turn context is unavailable (reason=retained_spawn_refused)"),
            "a missing machine code cannot prove a permanent setup problem"
        );
    }

    #[test]
    fn fourstart_retry_schedule_is_bounded_even_for_unknown_codes() {
        for code in [
            "",
            "new_backend_code",
            "linux_launch_binding_changed.extra",
            "linux_login_lock_busy",
        ] {
            let cause = format!("refused (reason=retained_spawn_refused machine_code={code})");
            assert!(super::passes_by_itself(&cause));
            for (n, seconds) in [10, 30, 60, 120, 300, 300].into_iter().enumerate() {
                assert_eq!(
                    super::not_sent_pause_ms(&cause, n as u64 + 1),
                    seconds * 1000
                );
            }
        }
        for code in [
            "sandbox_setup_required",
            "linux_launch_binding_changed",
            "linux_login_sign_in_again",
            "runtime_version_revoked",
        ] {
            assert!(!super::passes_by_itself(&format!(
                "refused (reason=retained_spawn_refused machine_code={code})"
            )));
        }
    }

    #[test]
    fn the_end_of_a_hold_is_read_from_the_refusal() {
        for (cause, ms) in [
            (
                "Pool a#b held, weekly used 74.0%: pacing waits until 1970-01-01T00:01:00.000Z (budget line 62.5%).",
                Some(60_000),
            ),
            (
                "Pool a#b held, weekly used 97.0%, reset 1970-01-01T00:02:00.000Z / x",
                Some(120_000),
            ),
            ("Pool a#b held, weekly used 97.0%, reset unknown / x", None),
            ("the sign-in is missing", None),
        ] {
            assert_eq!(super::held_until_ms(cause), ms, "{cause}");
        }
    }

    #[test]
    fn f5_renew_unavailable_retries_with_growing_pauses() {
        let cause = "could not ask the vendor (reason=linux_login_renew_unavailable)";
        assert!(super::passes_by_itself(cause));
        assert_eq!(super::not_sent_pause_ms(cause, 1), 10_000);
        assert_eq!(super::not_sent_pause_ms(cause, 2), 30_000);
        assert_eq!(super::not_sent_pause_ms(cause, 3), 60_000);
        assert_eq!(super::not_sent_pause_ms(cause, 4), 120_000);
        assert_eq!(super::not_sent_pause_ms(cause, 10), 300_000);
    }

    /// Whatever was held waits again: a task, a review and a question alike.
    #[test]
    fn every_kind_of_held_request_waits_again() {
        use crate::runner_svc::daemon::daemon_timer_fakes::MemStore;
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let store = MemStore::default();
        let text = |value: &str| JsonValue::String(value.into());
        for (kind, status, after) in [
            ("task", "interrupted", "queued"),
            ("review", "interrupted", "queued"),
            ("question", "interrupted", "queued"),
            ("finished", "completed", "completed"),
        ] {
            store
                .insert(
                    "runs",
                    &InsertRecord {
                        id: kind.into(),
                        fields: BTreeMap::from([
                            ("requestMessageId".to_string(), text(kind)),
                            ("status".to_string(), text(status)),
                        ]),
                    },
                )
                .unwrap();
            let lock =
                wefton_state_ports::store::project_lock::ProjectLock::acquire(&store, "p").unwrap();
            let message = wefton_state_ports::store::StoredRecord {
                id: kind.into(),
                version: 1,
                fields: BTreeMap::from([
                    ("project_id".into(), text("p")),
                    ("delivery_state".into(), text("QUEUED")),
                ]),
            };
            let mut writes = Vec::new();
            wefton_messages::request::commit_request(
                &store,
                &lock,
                &message,
                wefton_contracts::request::Event::Released,
                0,
                &mut writes,
            )
            .unwrap();
            store.commit_batch(&writes).unwrap();
            let row = store.get("runs", kind).unwrap().unwrap();
            assert_eq!(row.fields.get("status"), Some(&text(after)), "{kind}");
        }
    }
}

#[cfg(test)]
mod watch_pipe_tests {
    use super::*;
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, TestClock};
    use std::sync::Mutex;

    fn tree() -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some("p1".into()),
            },
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 4242,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "backend".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }

    /// A pipe a descendant holds open: the read waits until the tree close
    /// releases it, then the pipe is at its end.
    struct HeldPipe {
        gate: std::sync::mpsc::Receiver<()>,
        released: bool,
    }

    impl std::io::Read for HeldPipe {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.released {
                let _ = self.gate.recv();
                self.released = true;
            }
            Ok(0)
        }
    }

    fn unsupported() -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "unavailable".into(),
            details: BTreeMap::new(),
        }
    }

    /// The child exits at once; the descendants that hold the pipes
    /// survive a draining close and are ended only by a cancelling one,
    /// like with the real tree close.
    struct PipeHoldingProcess {
        releases: Mutex<Vec<std::sync::mpsc::Sender<()>>>,
        modes: Mutex<Vec<wefton_contracts::platform_tree_records::TreeCloseMode>>,
    }

    impl wefton_execution_ports::process::ProcessPort for PipeHoldingProcess {
        fn wait_exit(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            Ok(Some(wefton_execution_ports::process::ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        }
        fn spawn_detached(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            Err(unsupported())
        }
        fn spawn(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            Err(unsupported())
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(unsupported())
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(unsupported())
        }
        fn close_tree(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseStatus};
            self.modes.lock().unwrap().push(request.mode.clone());
            // Only a cancelling close ends the descendants that hold the
            // pipes; a draining close leaves them running and stays
            // unconfirmed, like the real tree close.
            let status = if request.mode == TreeCloseMode::Cancel {
                for release in self.releases.lock().unwrap().drain(..) {
                    let _ = release.send(());
                }
                TreeCloseStatus::VerifiedDead
            } else {
                TreeCloseStatus::CleanupUnconfirmed
            };
            Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status,
                tree_id: request.tree.tree_id.clone(),
                verified_scopes: Vec::new(),
                unconfirmed_scopes: Vec::new(),
                exit_code: None,
                signal: None,
                pending_operation_id: None,
            })
        }
    }

    /// A descendant that inherited the pipes and outlives the child must
    /// neither hold the watcher nor be ended with the turn: the watcher
    /// joins the readers bounded and closes the tree draining, so the
    /// descendant stays alive until the runner stops.
    #[test]
    fn watcher_detaches_from_held_pipes_without_ending_descendants() {
        use wefton_state_ports::store::{InsertRecord, StatePorts};
        let state = Arc::new(MemState {
            store: crate::runner_svc::daemon::daemon_timer_fakes::MemStore::default(),
        });
        let tree = tree();
        state
            .store()
            .insert(
                COLL_RUNNING,
                &InsertRecord {
                    id: "p1:a1".into(),
                    fields: BTreeMap::from([
                        ("run_id".into(), JsonValue::String("run1".into())),
                        (
                            "pid".into(),
                            JsonValue::Number(JsonNumber::Unsigned(u64::from(tree.root_pid))),
                        ),
                    ]),
                },
            )
            .unwrap();
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let (err_tx, err_rx) = std::sync::mpsc::channel();
        let process = Arc::new(PipeHoldingProcess {
            releases: Mutex::new(vec![out_tx, err_tx]),
            modes: Mutex::new(Vec::new()),
        });
        let watch = WatchRequest {
            trees: Arc::new(Mutex::new(Vec::new())),
            store: state.clone(),
            process: process.clone(),
            clock: Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            project_id: "p1".into(),
            row_id: "p1:a1".into(),
            run_id: "run1".into(),
            data_dir: std::path::PathBuf::from("/work"),
            typed_liveness: false,
            failure_limit: 3,
            done: ChildDone {
                agent_id: "a1".into(),
                message_id: "m1".into(),
                sender: "human:test".into(),
                end: TurnEnd::SentUnknown,
                reason: None,
                refused_for_good: false,
            },
            stopping: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let handle = wefton_execution_ports::process::ChildHandle {
            tree,
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(HeldPipe {
                gate: out_rx,
                released: false,
            }),
            stderr: Box::new(HeldPipe {
                gate: err_rx,
                released: false,
            }),
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(super::watch_child(watch, handle));
        });
        let watched = done_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the watcher must not wait forever for a held pipe");
        assert!(watched);
        assert_eq!(
            *process.modes.lock().unwrap(),
            [wefton_contracts::platform_tree_records::TreeCloseMode::Drain]
        );
        // The pipes were never released: the descendant outlives the turn.
        assert_eq!(process.releases.lock().unwrap().len(), 2);
        // Free the detached readers; they end when the pipes close.
        process.releases.lock().unwrap().clear();
    }
}
