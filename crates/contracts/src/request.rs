//! One request survives changes of run, host and delivery attempt. Times are UTC ms.
//! Only taking a route is a start. Publishing a queued retry spends nothing.
use serde::{Deserialize, Serialize};

pub const COLLECTION: &str = "turn-retries";
const DAY: u64 = 86_400_000;
const DELAYS: [u64; 4] = [10_000, 60_000, 300_000, 900_000];
const CAP: usize = 12;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Work,
    #[default]
    Question,
    Review,
    Rework,
    Confirmation,
    Dispatcher,
    Researcher,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Queued,
    Runs,
    Waits,
    Held,
    Stopped,
    Done,
    Unwanted,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Hold {
    pub cause: String,
    pub until_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Mark {
    pub tip: String,
    pub folder: String,
    pub answer: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    NoProgress,
    Daily,
    Seat,
    Legacy,
    Refusal,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
pub struct Row {
    #[serde(skip)]
    pub id: String,
    pub project_id: String,
    pub agent_id: String,
    pub task_id: Option<String>,
    pub part: Option<String>,
    pub kind: Kind,
    pub state: State,
    pub starts: Vec<u64>,
    pub tries: u8,
    pub cause: String,
    pub broken_ms: Option<u64>,
    pub next_ms: Option<u64>,
    pub work_mark: Mark,
    pub leader_seq: u64,
    pub hold: Option<Hold>,
    pub stop: Option<Stop>,
    pub told: Option<String>,
    pub diagnostic: Option<String>,
    pub turn: Option<String>,
}

impl Row {
    pub fn legacy(id: &str) -> Self {
        Self {
            id: id.into(),
            state: State::Stopped,
            stop: Some(Stop::Legacy),
            ..Self::default()
        }
    }

    pub fn terminal(&self) -> bool {
        matches!(self.state, State::Done | State::Unwanted)
    }

    fn delay(&self) -> u64 {
        DELAYS[usize::from(self.tries.clamp(1, 4) - 1)]
    }

    fn wait(&mut self, now: u64) {
        self.state = State::Waits;
        self.next_ms = Some(now.saturating_add(self.delay()));
    }

    fn stop(&mut self, why: Stop, effects: &mut Effects) {
        self.stop = Some(why);
        self.state = State::Stopped;
        self.next_ms = None;
        self.hold = None;
        if self.told.is_none() {
            self.told = Some(format!(
                "leader:request-stopped:{}:{}:{}",
                self.id,
                self.leader_seq,
                self.broken_ms.unwrap_or_default()
            ));
            effects.notify = true;
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Asked,
    Started(String),
    Broken(String),
    Exited {
        cause: String,
        diagnostic: String,
    },
    Refused(String),
    Held(Hold),
    HoldOver,
    /// A pre-send release or deliberate runner shutdown.
    Released,
    Answered,
    AnswerDigest(String),
    NewWord(u64),
    Progress(Mark),
    Retry,
    SeatChanged,
    Unwanted,
    Tick,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub start: bool,
    pub queue: bool,
    pub fail: bool,
    pub notify: bool,
}

/// The first broken delivery schedules retry 1. A failure *of* retry 4
/// stops it. Replaying a failure without a new Started cannot spend a try.
pub fn step(mut row: Row, event: Event, now: u64) -> (Row, Effects) {
    use State::*;
    let mut effects = Effects::default();
    if let Event::AnswerDigest(digest) = &event
        && row.state != Unwanted
        && row.work_mark.answer.is_empty()
    {
        row.work_mark.answer.clone_from(digest);
    }
    if row.terminal() {
        return (row, effects);
    }
    // Future stamps are retained across a backward clock adjustment.
    row.starts.retain(|at| now.saturating_sub(*at) < DAY);
    let full = row.starts.len() >= CAP;
    let before = row.state;
    let event = match event {
        Event::Exited { cause, diagnostic } if before == Runs => {
            // The first exit after a human instruction keeps its evidence.
            // An automatic retry must not flood the leader's inbox.
            if row.diagnostic.is_none() && !full && row.tries < 4 {
                row.diagnostic = Some(diagnostic);
            }
            Event::Broken(cause)
        }
        other => other,
    };
    match event {
        Event::Started(turn) if before == Queued && !full => {
            row.starts.push(now);
            row.state = Runs;
            row.turn = Some(turn);
            effects.start = true;
        }
        Event::Broken(cause) if before == Runs => {
            row.broken_ms = Some(now);
            row.cause = cause;
            effects.fail = true;
            if full {
                row.stop(Stop::Daily, &mut effects);
            } else if row.tries == 4 {
                row.stop(Stop::NoProgress, &mut effects);
            } else {
                row.tries += 1;
                row.wait(now);
            }
        }
        Event::Refused(cause) if matches!(before, Runs | Queued) => {
            row.cause = cause;
            row.broken_ms = Some(now);
            row.stop(Stop::Refusal, &mut effects);
            effects.fail = true;
        }
        Event::Held(hold) if matches!(before, Queued | Waits | Held) => {
            row.state = Held;
            row.hold = Some(hold);
        }
        Event::HoldOver if before == Held => {
            row.hold = None;
            row.state = if row.next_ms.is_some() { Waits } else { Queued };
        }
        Event::Released if before == Runs => row.state = Queued,
        Event::Answered | Event::AnswerDigest(_) => row.state = Done,
        Event::Unwanted => row.state = Unwanted,
        Event::SeatChanged if before != Stopped => {
            row.stop(Stop::Seat, &mut effects);
            effects.fail = true;
        }
        Event::Retry if !matches!(before, Runs | Held) && !full && row.stop != Some(Stop::Seat) => {
            row.tries = 1;
            row.stop = None;
            row.told = None;
            row.diagnostic = None;
            row.next_ms = None;
            row.state = Queued;
            effects.queue = true;
        }
        Event::NewWord(seq) if seq > row.leader_seq => {
            row.leader_seq = seq;
            if !full && row.stop != Some(Stop::Seat) {
                row.stop = None;
                row.told = None;
                row.diagnostic = None;
                row.tries = 0;
                if before == Held && row.next_ms.is_some() {
                    row.tries = 1;
                    row.next_ms = Some(now.saturating_add(row.delay()));
                } else if matches!(before, Stopped | Waits) {
                    row.tries = 1;
                    row.wait(now);
                }
            }
        }
        Event::Progress(mark) if mark != row.work_mark => {
            row.work_mark = mark;
            if before == Runs {
                row.tries = 0;
            } else if before == Waits {
                row.tries = 1;
                row.next_ms = Some(
                    row.next_ms
                        .unwrap_or(now)
                        .min(now.saturating_add(row.delay())),
                );
            }
        }
        Event::Tick if before == Waits => {
            let deadline = row
                .next_ms
                .unwrap_or(now)
                .min(now.saturating_add(row.delay()));
            row.next_ms = Some(deadline);
            if now >= deadline {
                row.state = Queued;
                row.next_ms = None;
            }
        }
        _ => {}
    }
    if row.state != Runs {
        row.turn = None;
    }
    if row.terminal() {
        row.hold = None;
        row.next_ms = None;
        row.stop = None;
    } else if full && matches!(row.state, Queued | Waits) {
        row.stop(Stop::Daily, &mut effects);
        effects.fail = true;
    }
    effects.queue |= before != Queued && row.state == Queued;
    (row, effects)
}

fn at(ms: u64) -> String {
    let date = wefton_foundation::local_time::day_text(ms / DAY);
    format!(
        "{date}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3600000 % 24,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

pub fn retry_command(row: &Row) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
        .arg(&row.id)
        .to_string()
}

pub fn next_command(row: &Row) -> Option<String> {
    match row.stop? {
        Stop::Seat => Some(match &row.task_id {
            Some(task) => {
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                    .arg(task)
                    .to_string()
            }
            None => "wefton agent list".into(),
        }),
        Stop::Daily if row.starts.len() >= CAP => None,
        _ => Some(retry_command(row)),
    }
}

/// All five readers use the same projection. An impediment is a short
/// explanation supplied by the owner of that seat, pool or runner.
pub fn words(row: &Row, seat: Option<&str>, hold: Option<&Hold>, runner: Option<&str>) -> String {
    use State::*;
    let prefix = match row.broken_ms {
        Some(ms) => format!("broken off at {0} ({1}) / 於 {0} 中斷, ", at(ms), row.cause),
        None => String::new(),
    };
    let next = retry_command(row);
    let state = match row.state {
        Done => "done / 已完成".into(),
        Unwanted => "no longer wanted / 不再需要".into(),
        Stopped => match row.stop {
            Some(Stop::Daily) if row.starts.len() < CAP => {
                format!(
                    "stopped after 12 starts in 24 hours / 24 小時內已啟動 12 次而停止, next: `{next}`"
                )
            }
            Some(Stop::Daily) => format!(
                "stopped after 12 starts in 24 hours / 24 小時內已啟動 12 次而停止，請於 {0} 後重試, next: run `{next}` after {0}",
                at(row
                    .starts
                    .iter()
                    .min()
                    .copied()
                    .unwrap_or_default()
                    .saturating_add(DAY))
            ),
            Some(Stop::Legacy) => {
                format!("stopped (from the version before) / 舊版請求已停止, next: `{next}`")
            }
            Some(Stop::Seat) => format!(
                "stopped because the seat retired or changed / 席位已退役或變更，請求已停止, next: `{}`",
                next_command(row).unwrap_or_default()
            ),
            Some(Stop::Refusal) => {
                format!("stopped after a refusal / 遭拒後已停止, next: `{next}`")
            }
            _ => format!(
                "stopped after 4 tries without progress / 重試 4 次均無進展，已停止, next: `{next}`"
            ),
        },
        _ if let Some(reason) = seat.or(runner) => format!("waiting because {reason} / 等待中"),
        _ if let Some(hold) = hold.or(row.hold.as_ref()) => match hold.until_ms {
            Some(ms) => format!(
                "held until {0} because {1} / 暫停至 {0}",
                at(ms),
                hold.cause
            ),
            None => format!("held because {} / 暫停中", hold.cause),
        },
        Runs => "runs / 執行中".into(),
        Queued => "queued / 已排隊".into(),
        Waits => format!(
            "goes on by itself at {0}, try {1} of 4 / 將於 {0} 自動繼續，第 {1} 次重試，共 4 次",
            at(row.next_ms.unwrap_or_default()),
            row.tries
        ),
        Held => "held / 暫停中".into(),
    };
    format!("{prefix}{state}")
}

#[cfg(test)]
mod goeson_tests {
    use super::*;

    #[test]
    fn request_lives_100000() {
        // The oracle records the full history, independent of step's
        // rolling window. After the random prefix the vendor always dies.
        let mut seed = 73u64;
        let mut random = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 32
        };
        for life in 0..100_000 {
            let mut row = Row {
                id: life.to_string(),
                leader_seq: 7,
                ..Row::default()
            };
            let mut now = DAY;
            let mut history = Vec::new();
            let mut active = false;
            let mut notified = false;
            for n in 0..64 {
                if row.terminal() || (n > 20 && row.state == State::Stopped) {
                    break;
                }
                now += random() % 1_000_000;
                let event = if n < 20 {
                    match random() % 18 {
                        0 => Event::NewWord(random() % 20),
                        1 => Event::Held(Hold {
                            cause: "rate".into(),
                            until_ms: Some(now + 10),
                        }),
                        2 => Event::Retry,
                        3 => Event::Progress(Mark {
                            folder: random().to_string(),
                            ..Mark::default()
                        }),
                        4 if n > 10 => Event::Answered,
                        5 if n > 12 => Event::Unwanted,
                        6 if n > 13 => Event::SeatChanged,
                        7 => Event::Started("contender".into()),
                        8 => Event::Broken("duplicate".into()),
                        9 => {
                            now += DAY;
                            Event::Tick
                        }
                        _ => action(&row, n),
                    }
                } else {
                    now += 900_000;
                    action(&row, n)
                };
                let before = row.state;
                let tries = row.tries;
                let progress = matches!(&event,Event::Progress(mark) if *mark!=row.work_mark);
                let held = matches!(event, Event::Held(_));
                let (next, e) = step(row, event, now);
                if e.start {
                    assert!(!active);
                    assert_eq!(before, State::Queued);
                    history.push(now);
                }
                assert!(history.iter().filter(|at| now - **at < DAY).count() <= 12);
                assert_eq!(
                    next.starts,
                    history
                        .iter()
                        .copied()
                        .filter(|at| now - *at < DAY)
                        .collect::<Vec<_>>()
                );
                if held {
                    assert_eq!(next.tries, tries)
                }
                if progress && before == State::Runs {
                    assert_eq!(next.tries, 0);
                    assert_eq!(next.state, State::Runs);
                }
                if e.notify {
                    assert!(!notified);
                    notified = true;
                }
                if next.state != State::Stopped {
                    notified = false;
                }
                active = next.state == State::Runs;
                assert_eq!(active, next.turn.is_some());
                row = next;
            }
            assert!(
                row.terminal() || row.state == State::Stopped && notified && row.told.is_some(),
                "{row:?}"
            );
        }
    }

    fn action(row: &Row, n: u64) -> Event {
        match row.state {
            State::Queued => Event::Started(n.to_string()),
            State::Runs => Event::Broken("process_exited".into()),
            State::Held => Event::HoldOver,
            _ => Event::Tick,
        }
    }

    #[test]
    fn exit_evidence_once_between_human_instructions() {
        let mut row = Row::default();
        for (now, expected) in [(0, "0"), (10_000, "0"), (10_001, "10001")] {
            let event = if now == 10_001 {
                Event::Retry
            } else {
                Event::Tick
            };
            row = step(row, event, now).0;
            row = step(row, Event::Started(now.to_string()), now).0;
            row = step(
                row,
                Event::Exited {
                    cause: "process_exited".into(),
                    diagnostic: now.to_string(),
                },
                now,
            )
            .0;
            assert_eq!(row.state, State::Waits);
            assert_eq!(row.diagnostic.as_deref(), Some(expected));
        }
        assert_eq!(row.starts.len(), 3);
    }

    #[test]
    fn rolling_day_does_not_reset_on_new_word_or_progress() {
        let mut row = Row::default();
        for i in 1..=12 {
            let now = i * 100_000;
            let (running, e) = step(row, Event::Started(i.to_string()), now);
            assert!(e.start);
            let running = step(running, Event::NewWord(i), now).0;
            let (broken, e) = step(running, Event::Broken("signal 9".into()), now);
            assert_eq!(e.notify, i == 12);
            row = step(broken, Event::Tick, now + 10_000).0;
        }
        assert_eq!(row.stop, Some(Stop::Daily));
        for event in [
            Event::NewWord(15),
            Event::Retry,
            Event::Started("extra".into()),
        ] {
            let (next, e) = step(row, event, DAY);
            assert_eq!(next.state, State::Stopped);
            assert!(!e.start && !e.notify);
            row = next;
        }
        let (row, e) = step(row, Event::Retry, DAY + 100_000);
        assert!(e.queue);
        assert_eq!(row.starts.len(), 11);
    }

    #[test]
    fn backoff_and_replay_tell_once() {
        let mut now = DAY * 2;
        let mut row = Row {
            leader_seq: 13,
            ..Row::default()
        };
        for delay in [10_000, 60_000, 300_000, 900_000, 0] {
            let running = step(row, Event::Started("turn".into()), now).0;
            let (broken, e) = step(running, Event::Broken("signal 9".into()), now);
            assert_eq!(e.notify, delay == 0);
            assert_eq!(broken.cause, "signal 9");
            assert_eq!(
                step(broken.clone(), Event::Broken("replay".into()), now),
                (broken.clone(), Effects::default())
            );
            if delay == 0 {
                row = step(broken, Event::NewWord(13), now).0;
                assert_eq!(row.stop, Some(Stop::NoProgress));
            } else {
                assert_eq!(broken.next_ms, Some(now + delay));
                let back = step(broken.clone(), Event::Tick, now - DAY).0;
                assert_eq!(back.next_ms, Some(now - DAY + delay));
                assert_eq!(step(back, Event::Tick, now + DAY).0.state, State::Queued);
                now += delay;
                row = step(broken, Event::Tick, now).0;
            }
        }
        assert_eq!(step(row, Event::NewWord(14), now).0.tries, 1);
    }
}
