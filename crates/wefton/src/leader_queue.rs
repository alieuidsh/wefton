//! The leader's queue: everything that waits for the leader right now,
//! each with the exact next command. Shared by `status` (a section) and
//! `inbox` (the whole output), so a leader back from idle sees the same
//! queue on both (A10/B12/T3/T8).

mod delivery;
mod orphans;
mod review;
mod status;
mod tasks;
mod turns;

use delivery::{exited_items, leader_message_items, notice_items};
pub(crate) use delivery::{mark_shown, message_body};
use orphans::orphan_item;
pub(crate) use orphans::unfinished_handover;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub(crate) use review::inject_runner_waiting;
pub(crate) use review::{observed_review, observed_review_indexed, runner_running, start_runner};
use review::{reported_item, turn_running};
pub(crate) use status::{
    at_data_dir, human_status, inject_status, prepare_status, queue_json, status_json,
};
pub(crate) use tasks::request_lines;
use tasks::{error_item, limit_item, message_recheck_failed, scan_tasks};
use turns::{ended_items, failed_start_items, hold_items};
mod review_advice;
pub(crate) use review_advice::Advice;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_messages::reader::{Reader, seat};
use wefton_state_ports::leader_inbox::Notice;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

pub(crate) fn runner_status_command(project: &str, actor: Option<&str>) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string()
}

/// An ephemeral receipt belongs only to a line that actually made the
/// final screen. Nothing about delivery is stored in the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Receipt {
    Message(u64),
    Notice(Notice),
    Overflow(u64),
}

/// One thing waiting for the leader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    /// `question`, `reported`, `failed`, or `notice`.
    pub kind: &'static str,
    pub project: String,
    pub task: Option<String>,
    /// The bilingual one-liner, next command included (except notices, whose
    /// own text guides).
    pub text: String,
    /// The bare next command, when there is one.
    pub next: Option<String>,
    /// Stable id for the wait `open` list: the task id or the notice id;
    /// empty on `+N more` rows, which are counts, not items.
    pub item_id: String,
    /// Stable state marker for the open hash: the task state or the
    /// notice kind, so the same item in a new state hashes anew.
    pub state: String,
    /// When the wait started, for display (`-` when the row says nothing).
    pub since: String,
    /// The same moment in unix ms, for oldest-first order (0 when unknown).
    pub since_ms: u64,
    /// Hidden count on `+N more` rows; 0 on real items.
    pub more: u64,
    receipt: Option<Receipt>,
}

impl QueueItem {
    pub(crate) fn notice_event(&self) -> Option<JsonValue> {
        let notice = match &self.receipt {
            Some(Receipt::Notice(notice)) => notice.clone(),
            Some(Receipt::Overflow(_)) => wefton_state_ports::leader_inbox::Notice {
                id: self.item_id.clone(),
                kind: "leader_inbox_overflow".into(),
                agent: String::new(),
                text: self.text.clone(),
                at_ms: 0,
            },
            _ => return None,
        };
        Some(wefton_messages::wait_events::notice_json(
            notice, &self.text,
        ))
    }
}

/// Items shown per kind before the overflow line.
const KIND_CAP: usize = 20;

fn text_of(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    }
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    row.fields.get(key).and_then(text_of)
}

fn is_blocked(row: &StoredRecord) -> bool {
    matches!(row.fields.get("blocked"), Some(JsonValue::Bool(true)))
}

/// A task row's last change as display text and unix ms: the stored
/// ISO time, or unknown when the row predates stamps.
fn task_since(row: &StoredRecord) -> (String, u64) {
    match field(row, "updatedAt").or_else(|| field(row, "createdAt")) {
        Some(at) => (at.to_string(), iso_ms(at).unwrap_or(0)),
        None => ("-".to_string(), 0),
    }
}

fn iso_ms(at: &str) -> Option<u64> {
    let since = wefton_foundation::runtime_time::parse_iso_time(at)?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(since.as_millis()).ok()
}

/// Unix ms as an ISO instant: the notice `since` in the wait `open` list.
fn iso_from_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let clock = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        clock / 3600,
        (clock % 3600) / 60,
        clock % 60,
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn more_item(project_id: &str, kind: &'static str, rest: usize, actor: Option<&str>) -> QueueItem {
    let actor = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner");
    let list = if kind == "notice" || kind == "message" {
        wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
            .flag("project", project_id)
            .opt_flag("actor", actor)
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "list"])
            .flag("project", project_id)
            .opt_flag("actor", actor)
            .to_string()
    };
    QueueItem {
        kind,
        project: project_id.to_string(),
        task: None,
        text: format!("+{rest} more {kind}; see `{list}` / 另有 {rest} 筆{kind}；請看 `{list}`"),
        next: Some(list),
        item_id: String::new(),
        state: "more".to_string(),
        since: "-".to_string(),
        since_ms: 0,
        more: rest as u64,
        receipt: None,
    }
}

/// Everything a `wait` carries as `open`: the same queue `status`
/// shows plus the held seats and ended turns from the records `status`
/// reads — uncapped, so `wait_open` sorts everything by time first and
/// cuts once, and `--agent` filters as it filters the events.
#[allow(clippy::too_many_arguments)]
pub fn collect_open(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    now_ms: u64,
    reader: &Reader<'_>,
    data_dir: &std::path::Path,
) -> Vec<QueueItem> {
    let advice = Advice::new(project_id, data_dir, actor);
    let (messages, failed_mail) =
        leader_message_items(&advice, store, project_id, actor, agent, reader, true);
    let (questions, reported, mut failed) = scan_tasks(
        &advice,
        root,
        store,
        project_id,
        actor,
        agent,
        data_dir,
        failed_mail,
    );
    let mut items = notice_items(store, project_id, actor, agent, &mut failed);
    items.extend(messages);
    items.extend(questions);
    items.extend(reported);
    items.extend(failed);
    items.extend(hold_items(root, project_id, actor, now_ms));
    let mut ended = ended_items(store, project_id, actor, agent);
    ended.extend(failed_start_items(store, project_id, actor, agent));
    items.extend(ended);
    items
}

/// Everything waiting for the leader in one project: pending notices
/// (spawn failures, holds), blocked questions, tasks awaiting review,
/// failed tasks. `actor` fills the `--actor` of each next command; without
/// it the commands rely on the reader's context. Items cap per kind; the
/// overflow names `task list`. Worker words are scrubbed at render, like
/// `wait` scrubs its events.
pub fn collect(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    reader: &Reader<'_>,
    data_dir: &std::path::Path,
) -> Vec<QueueItem> {
    let advice = Advice::new(project_id, data_dir, actor);
    let (messages, failed_mail) =
        leader_message_items(&advice, store, project_id, actor, None, reader, false);
    let (mut questions, mut reported, mut failed) = scan_tasks(
        &advice,
        root,
        store,
        project_id,
        actor,
        None,
        data_dir,
        failed_mail,
    );
    let hidden_questions = questions.len().saturating_sub(KIND_CAP);
    let hidden_reported = reported.len().saturating_sub(KIND_CAP);
    let hidden_failed = failed.len().saturating_sub(KIND_CAP);
    questions.truncate(KIND_CAP);
    reported.truncate(KIND_CAP);
    let mut notices = notice_items(store, project_id, actor, None, &mut failed);
    failed.truncate(KIND_CAP);
    let mut items = Vec::new();
    let hidden_notices = notices.len().saturating_sub(KIND_CAP);
    notices.truncate(KIND_CAP);
    for (kind, mut group, rest) in [
        ("notice", notices, hidden_notices),
        ("message", messages, 0),
        ("question", questions, hidden_questions),
        ("reported", reported, hidden_reported),
        ("failed", failed, hidden_failed),
    ] {
        if rest > 0 {
            // Notices are not tasks: `task list` cannot show them, but
            // `wait` delivers them.
            group.push(more_item(project_id, kind, rest, actor));
        }
        items.extend(group);
    }
    items
}

/// What a `wait` carries as `open`: the same queue `status` shows,
/// newest first, capped, every item with its one Next command.
pub struct WaitOpen {
    pub shown: Vec<QueueItem>,
    pub more: u64,
    pub more_command: String,
    /// Short hash of the ids and states of the whole open list (not
    /// just the shown cap), for the wait cursor.
    pub hash: String,
}

/// Items printed per `wait` before the overflow line.
pub const OPEN_CAP: usize = 20;

/// Urgency rank for the flat `wait` cut: blocked workers first, system
/// notices last. Unknown kinds sort with notices, never first.
fn kind_rank(kind: &str) -> u8 {
    match kind {
        "question" => 0,
        "reported" => 1,
        "failed" => 2,
        _ => 3,
    }
}

/// Reshape the leader queue into the wait `open` list: drop the
/// per-kind `+N more` rows into one hidden count, newest first, at most
/// `OPEN_CAP` shown. Notices point at the inbox, so every open item
/// carries the one Next command. Pure read: no writes for this.
pub fn wait_open(items: Vec<QueueItem>, project: &str, actor: &str) -> WaitOpen {
    let mut more = 0u64;
    let mut real: Vec<QueueItem> = items
        .into_iter()
        .filter(|item| {
            if item.more > 0 {
                more += item.more;
                false
            } else {
                true
            }
        })
        .collect();
    // The newest and most urgent first (live 12-28: oldest-first buried
    // the fresh work under days-old timers). The flat cut at OPEN_CAP
    // must not let a notice flood bury blocked work, so kinds rank
    // before time: a live blocked worker burns now (question), then
    // reviewable results (reported), failed triage (failed), and system
    // notices last (the inbox keeps every kind under its own cap, so
    // nothing is lost there). Newest first within a kind; ties stay
    // stable by id.
    // Delivery notices drain in inbox order. The overflow receipt was
    // appended last and keeps its reserved place at the end of the page.
    real.sort_by(|left, right| {
        match (left.kind == "notice", right.kind == "notice") {
            (true, true) => return std::cmp::Ordering::Equal,
            (true, false) => return std::cmp::Ordering::Greater,
            (false, true) => return std::cmp::Ordering::Less,
            (false, false) => {}
        }
        (kind_rank(left.kind), right.since_ms, &left.item_id).cmp(&(
            kind_rank(right.kind),
            left.since_ms,
            &right.item_id,
        ))
    });
    let hash = open_hash(&real, project);
    // Recurring task rows must not starve mail that only wait can drain.
    // Keep one place for each kind and the overflow count at the cut.
    if real.len() > OPEN_CAP {
        let mut reserved = std::collections::BTreeSet::new();
        let mut chosen: std::collections::BTreeSet<_> = real
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                reserved.insert((
                    item.kind,
                    matches!(item.receipt, Some(Receipt::Overflow(_))),
                ))
            })
            .map(|(index, _)| index)
            .take(OPEN_CAP)
            .collect();
        for index in 0..OPEN_CAP {
            if chosen.len() == OPEN_CAP {
                break;
            }
            chosen.insert(index);
        }
        more += (real.len() - chosen.len()) as u64;
        real = real
            .into_iter()
            .enumerate()
            .filter_map(|(index, item)| chosen.contains(&index).then_some(item))
            .collect();
    }
    let agent_reader = actor.starts_with("agent:");
    for item in &mut real {
        if item.next.is_none() {
            let command = wefton_foundation::next_command::PrintedCommand::wefton(&["inbox"])
                .flag("project", project)
                .opt_flag(
                    "actor",
                    Some(actor)
                        .filter(|actor| !actor.trim().is_empty() && *actor != "human:runner"),
                )
                .to_string();
            if agent_reader {
                item.text.push_str(&format!("\nNext: `{command}`"));
            } else {
                item.text
                    .push_str(&format!("\nNext: `{command}` / 下一步：`{command}`"));
            }
            item.next = Some(command);
        }
    }
    WaitOpen {
        shown: real,
        more_command: wefton_foundation::next_command::PrintedCommand::wefton(&["status"])
            .raw("--human")
            .to_string(),
        more,
        hash,
    }
}

/// Short FNV-1a hash of the open list, 12 hex chars: the project id,
/// then kind, id and state marker per item over the WHOLE list, not
/// just the shown cap — nothing that moves with the clock or the
/// reader, so the same list hashes the same, any new, resolved,
/// moved or hidden-beyond-the-cut item hashes anew, and no other
/// project's list hashes the same.
pub fn open_hash(items: &[QueueItem], project: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [project] {
        for byte in part.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let mut stable: Vec<_> = items.iter().collect();
    stable.sort_by(|a, b| (a.kind, &a.item_id, &a.state).cmp(&(b.kind, &b.item_id, &b.state)));
    for item in stable {
        for part in [item.kind, item.item_id.as_str(), item.state.as_str()] {
            for byte in part.bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

/// The `wait` human lines for the open list: one `open` line per item,
/// then the overflow line when items hide behind the cap.
pub fn open_text_lines(open: &WaitOpen) -> Vec<String> {
    let mut lines: Vec<String> = open
        .shown
        .iter()
        .map(|item| {
            format!(
                "open {} {} {}",
                Screen::label(Outside::read(&item.item_id)),
                Screen::label(Outside::read(&item.since)),
                item.text
            )
        })
        .collect();
    if open.more > 0 {
        lines.push(format!("and {} more: {}", open.more, open.more_command));
    }
    lines
}

#[cfg(test)]
mod open_tests {
    use super::*;

    fn item(id: &str, state: &str, since_ms: u64) -> QueueItem {
        QueueItem {
            kind: "question",
            project: "p".to_string(),
            task: Some(id.to_string()),
            text: format!("task {id} waits"),
            next: Some("wefton task show".to_string()),
            item_id: id.to_string(),
            state: state.to_string(),
            since: "-".to_string(),
            since_ms,
            more: 0,
            receipt: None,
        }
    }

    #[test]
    fn iso_round_trip() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1), "1970-01-01T00:00:00.001Z");
        assert_eq!(iso_from_ms(1_767_225_600_000), "2026-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1_767_225_661_234), "2026-01-01T00:01:01.234Z");
        for ms in [
            0,
            1,
            999,
            1_000,
            86_400_000,
            1_767_225_661_234,
            4_102_444_800_000,
        ] {
            assert_eq!(iso_ms(&iso_from_ms(ms)), Some(ms), "round trip {ms}");
        }
    }

    #[test]
    fn open_hash_moves_with_id_or_state_only() {
        let base = vec![item("a", "ASSIGNED:blocked", 10)];
        let same = vec![item("a", "ASSIGNED:blocked", 99)];
        assert_eq!(
            open_hash(&base, "p"),
            open_hash(&same, "p"),
            "time never moves the hash"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&[item("b", "ASSIGNED:blocked", 10)], "p"),
            "a new id hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&[item("a", "REPORTED:noreviewer", 10)], "p"),
            "a new state hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(
                &[item("a", "ASSIGNED:blocked", 10), item("b", "FAILED", 5)],
                "p"
            ),
            "a resolved item hashes anew"
        );
        assert_ne!(
            open_hash(&base, "p"),
            open_hash(&base, "q"),
            "another project never hashes the same"
        );
        let hash = open_hash(&base, "p");
        assert_eq!(hash.len(), 12);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn wait_open_repeated_read_hashes_the_same() {
        let items = vec![
            item("taken", "notice:stall_notice", 1),
            item("kept", "ASSIGNED:blocked", 2),
            item("fresh", "FAILED", 3),
        ];
        let once = wait_open(items.clone(), "p", "human:op");
        let twice = wait_open(items, "p", "human:op");
        assert_eq!(once.hash, twice.hash, "a repeated read hashes the same");
    }

    #[test]
    fn wait_open_is_newest_first_capped_with_one_count() {
        let mut items: Vec<QueueItem> = (0..25)
            .map(|n| item(&format!("t{n:02}"), "ASSIGNED:blocked", 100 - n))
            .collect();
        items.push(QueueItem {
            more: 3,
            ..item("+", "more", 0)
        });
        let open = wait_open(items, "p", "agent:lead-1");
        assert_eq!(open.shown.len(), OPEN_CAP);
        assert_eq!(open.more, 3 + 5);
        assert_eq!(open.shown[0].item_id, "t00");
        assert_eq!(open.shown[19].item_id, "t19");
        let lines = open_text_lines(&open);
        assert_eq!(lines.len(), OPEN_CAP + 1);
        assert!(lines[0].starts_with("open t00 "), "{}", lines[0]);
        assert_eq!(lines[OPEN_CAP], "and 8 more: wefton status --human");
    }

    #[test]
    fn wait_open_gives_notices_the_inbox_command() {
        let mut notice = item("n1", "notice:stall_notice", 7);
        notice.kind = "notice";
        notice.text = "something waits".to_string();
        notice.next = None;
        let open = wait_open(vec![notice], "p", "agent:lead-1");
        assert_eq!(open.more, 0);
        let shown = &open.shown[0];
        assert_eq!(
            shown.next.as_deref(),
            Some("wefton inbox --project p --actor agent:lead-1")
        );
        assert!(
            shown
                .text
                .contains("Next: `wefton inbox --project p --actor agent:lead-1`"),
            "{}",
            shown.text
        );
    }
}
