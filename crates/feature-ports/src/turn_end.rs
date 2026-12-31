//! How one `session run` child ended, decided by the child itself and read by
//! whatever counts tries, wakes or fails a message.
//! 一個 `session run` 子程序如何結束；由子程序自行判定，供計算嘗試次數、喚醒或
//! 將訊息判為失敗的程式讀取。

use std::sync::atomic::{AtomicBool, Ordering};

/// Exit code of a `session run` that failed before anything was sent to the
/// model (agent busy, quota or budget held, launch refused). Such an end never
/// counts against a message or an agent.
pub const NOT_SENT_EXIT: u8 = 75;

/// Set by the runner on the children it starts. Only they answer with
/// [`NOT_SENT_EXIT`]; a command a person runs keeps the usual exit codes.
pub const REPORT_ENV: &str = "WEFTON_TURN_END_CODE";

static SEND_BEGUN: AtomicBool = AtomicBool::new(false);

/// Called right before a turn is handed to a transport. One `session run`
/// process runs one command, so a process-wide mark is exact for it.
pub fn note_send_begun() {
    SEND_BEGUN.store(true, Ordering::SeqCst);
}

/// True once this process has handed a turn to a transport.
pub fn send_begun() -> bool {
    SEND_BEGUN.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    Completed,
    /// Nothing was sent: try again later, count nothing.
    NotSent,
    /// Sent (or not provably unsent) and the run reported a failure.
    SentFailed,
    /// No exit code (killed): whether the work was done is not known.
    SentUnknown,
}

pub fn classify_exit(code: Option<i32>) -> TurnEnd {
    match code {
        Some(0) => TurnEnd::Completed,
        Some(code) if code == i32::from(NOT_SENT_EXIT) => TurnEnd::NotSent,
        Some(_) => TurnEnd::SentFailed,
        None => TurnEnd::SentUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_have_one_meaning() {
        assert_eq!(classify_exit(Some(0)), TurnEnd::Completed);
        assert_eq!(classify_exit(Some(75)), TurnEnd::NotSent);
        assert_eq!(classify_exit(Some(1)), TurnEnd::SentFailed);
        assert_eq!(classify_exit(None), TurnEnd::SentUnknown);
    }
}
