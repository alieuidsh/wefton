//! Whether an agent's process tree is working while its session is silent.
//!
//! No event arrives while a tool call runs, so a long build or test run looks
//! like a stalled session. The CPU time of the tree tells them apart. The last
//! sample is kept in the store, so a restarted daemon goes on from it.

use super::*;

const COLL_TREE_ACTIVITY: &str = "runner-tree-activity";
const COLL_STALL_CLOCK: &str = "runner-stall-clock";
/// Shortest time between two compared samples; also how long a session is
/// silent before the first one is taken.
pub(super) const SAMPLE_EVERY_MS: u64 = 60_000;
/// CPU time a tree may use per minute and still count as waiting: 2 % of one
/// core. A poll loop or an idle program's timers stay well below it, a
/// compiler or a test run uses many times as much.
const TRIFLE_CPU_MS_PER_MINUTE: u64 = 1_200;

/// What the samples say about one turn's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TreeWork {
    /// The CPU time cannot be read: decide as without it.
    Unreadable,
    /// Only one sample so far, too young to compare.
    Pending,
    /// The last time the tree was seen working, if ever.
    Seen(Option<u64>),
}

fn key(project_id: &str, agent_id: &str) -> String {
    format!("{project_id}:{agent_id}")
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

/// The last time this turn's tree was seen working.
pub(super) fn worked_ms(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    started_ms: u64,
) -> Result<Option<u64>, WeftonError> {
    let record = runner
        ._state
        .store()
        .get(COLL_TREE_ACTIVITY, &key(project_id, agent_id))?;
    Ok(record
        .filter(|record| {
            field_u64(record, "pid") == Some(u64::from(pid))
                && field_u64(record, "started_ms") == Some(started_ms)
        })
        .and_then(|record| field_u64(&record, "worked_ms")))
}

/// Samples the tree of one turn and says when it last worked.
pub(super) fn observe(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    started_ms: u64,
    silent_ms: u64,
    now: u64,
) -> Result<TreeWork, WeftonError> {
    // Never sampled for an id that could mean a group or the system.
    if pid < 2 {
        return Ok(TreeWork::Unreadable);
    }
    let store = runner._state.store();
    let id = key(project_id, agent_id);
    let record = store.get(COLL_TREE_ACTIVITY, &id)?;
    let same_turn = record.as_ref().filter(|record| {
        field_u64(record, "pid") == Some(u64::from(pid))
            && field_u64(record, "started_ms") == Some(started_ms)
    });
    let previous = same_turn.and_then(|record| {
        Some((
            field_u64(record, "sampled_ms")?,
            field_u64(record, "cpu_ms")?,
        ))
    });
    let mut worked = same_turn.and_then(|record| field_u64(record, "worked_ms"));
    let compared = same_turn.is_some_and(|record| field_u64(record, "compared") == Some(1));
    // A clock put back makes the sample due, not young for ever.
    let elapsed = previous.map(|(at, _)| now.checked_sub(at).unwrap_or(SAMPLE_EVERY_MS));
    if elapsed.is_some_and(|elapsed| elapsed < SAMPLE_EVERY_MS) {
        return Ok(if compared {
            TreeWork::Seen(worked)
        } else {
            TreeWork::Pending
        });
    }
    let Ok((Some(cpu), tool)) = runner._process.tree_and_tool_cpu_ms(pid) else {
        return Ok(TreeWork::Unreadable);
    };
    let tool_before = same_turn.and_then(|record| field_u64(record, "tool_ms"));
    let (mut grew, mut tool_grew) = (false, false);
    if let (Some((_, before)), Some(elapsed)) = (previous, elapsed) {
        // A smaller total means a member left the tree; only growth counts.
        let trifle = elapsed.saturating_mul(TRIFLE_CPU_MS_PER_MINUTE) / 60_000;
        if cpu.saturating_sub(before) > trifle {
            worked = Some(now);
            grew = true;
        }
        tool_grew = tool
            .zip(tool_before)
            .is_some_and(|(tool, before)| tool.saturating_sub(before) > trifle);
    }
    let mut fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(project_id.into()),
        ),
        ("agent_id".to_string(), JsonValue::String(agent_id.into())),
        ("pid".to_string(), number(u64::from(pid))),
        ("started_ms".to_string(), number(started_ms)),
        ("sampled_ms".to_string(), number(now)),
        ("cpu_ms".to_string(), number(cpu)),
        (
            "compared".to_string(),
            number(u64::from(previous.is_some())),
        ),
        ("grew".to_string(), number(u64::from(grew))),
        ("tool_grew".to_string(), number(u64::from(tool_grew))),
    ]);
    if let Some(worked) = worked {
        fields.insert("worked_ms".into(), number(worked));
    }
    if let Some(tool) = tool {
        fields.insert("tool_ms".into(), number(tool));
    }
    match record {
        Some(record) => {
            store.update(COLL_TREE_ACTIVITY, &id, Some(record.version), &mut |row| {
                row.fields = fields.clone();
                Ok(Some(row.clone()))
            })?;
        }
        None => {
            store.insert(
                COLL_TREE_ACTIVITY,
                &wefton_state_ports::store::InsertRecord { id, fields },
            )?;
        }
    }
    // A first look decides where the whole CPU time of the tree is less than
    // a waiting one may use in the silent time: it cannot have been working.
    let idle_all_along = cpu <= silent_ms.saturating_mul(TRIFLE_CPU_MS_PER_MINUTE) / 60_000;
    Ok(if previous.is_some() || idle_all_along {
        TreeWork::Seen(worked)
    } else {
        TreeWork::Pending
    })
}

/// A fresh CPU sample shows work. Only a foreground tool reported for
/// this turn, already running at the sample and still current, lets the
/// board say the turn is working in a tool.
pub(super) fn shows_work(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    started_ms: u64,
    tool_since_ms: Option<u64>,
    now: u64,
) -> Result<Option<bool>, WeftonError> {
    let record = runner
        ._state
        .store()
        .get(COLL_TREE_ACTIVITY, &key(project_id, agent_id))?;
    Ok(record
        .filter(|record| {
            field_u64(record, "pid") == Some(u64::from(pid))
                && field_u64(record, "started_ms") == Some(started_ms)
                && field_u64(record, "grew") == Some(1)
        })
        .and_then(|record| {
            let sampled = field_u64(&record, "sampled_ms")?;
            if now.checked_sub(sampled)? >= 2 * SAMPLE_EVERY_MS {
                return None;
            }
            let foreground = tool_since_ms.is_some_and(|at| (started_ms..=sampled).contains(&at));
            // Some hosts can further distinguish CPU of the tool itself.
            let active = field_u64(&record, "tool_ms").is_none()
                || field_u64(&record, "tool_grew") == Some(1);
            Some(foreground && active)
        }))
}

/// Time gone by since `since`, without the jumps of the clock this runner has
/// seen (a machine that slept, a clock set forward), and counted round by
/// round: a clock put back does not hold the count up, also after a restart.
pub(super) fn elapsed(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    what: &str,
    since: u64,
    now: u64,
) -> Result<u64, WeftonError> {
    let by_clock = super::age_ms(runner, since, now);
    let store = runner._state.store();
    let id = format!("{}:{what}", key(project_id, agent_id));
    let record = store.get(COLL_STALL_CLOCK, &id)?;
    let kept = record
        .as_ref()
        .filter(|record| field_u64(record, "since") == Some(since))
        .and_then(|record| Some((field_u64(record, "gone")?, field_u64(record, "seen")?)));
    let gone = match kept {
        Some((gone, seen)) => gone.saturating_add(super::age_ms(runner, seen, now)),
        None => by_clock,
    };
    // Written about once a minute while silent, and at once when the clock
    // stands before the last look.
    let due = match kept {
        Some((_, seen)) => now < seen || now - seen >= SAMPLE_EVERY_MS,
        None => now < since || by_clock >= SAMPLE_EVERY_MS,
    };
    if due {
        let fields = BTreeMap::from([
            ("since".to_string(), number(since)),
            ("gone".to_string(), number(gone)),
            ("seen".to_string(), number(now)),
        ]);
        match record {
            Some(record) => {
                store.update(COLL_STALL_CLOCK, &id, Some(record.version), &mut |row| {
                    row.fields = fields.clone();
                    Ok(Some(row.clone()))
                })?;
            }
            None => {
                store.insert(
                    COLL_STALL_CLOCK,
                    &wefton_state_ports::store::InsertRecord { id, fields },
                )?;
            }
        }
    }
    Ok(gone)
}
