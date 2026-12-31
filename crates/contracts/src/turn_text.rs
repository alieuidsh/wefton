//! What a turn said, by how the turn ended.
//!
//! Two types, made at one place ([`TurnText::from_turn`], where the end of
//! the turn is known): [`FinalAnswer`] when the vendor said the turn is
//! complete, [`EarlyText`] for every other end. Only a [`FinalAnswer`] may
//! be read for a VERDICT, a TASK_REPORT, a DISPATCH, a promise or any other
//! directive: the readers take that type and nothing else, so an early text
//! stops compiling where a directive is read.
//!
//! An [`EarlyText`] goes to the evidence, the leader and the next turn's
//! brief only as [`EarlyText::quoted`]: a quotation of an unfinished turn,
//! with its directives inert.
//!
//! The type is stored with the text (the `early` mark beside the `reply` of
//! a turn-intent row, a verdict attempt, or a settled canned notice) and
//! read back through [`TurnText::from_stored`]. A row without the mark
//! counts as early.

use crate::turn_contract::{TurnResult, TurnStatus};

/// The one predicate: the vendor said the turn is complete.
pub fn turn_ended_final(result: &TurnResult) -> bool {
    result.ok && result.status == TurnStatus::Completed
}

/// The text of a turn the vendor completed: the only text a directive
/// reader may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalAnswer(String);

/// The text of a turn that ended any other way: evidence, never a directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlyText(String);

/// What a turn said, typed by its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnText {
    Final(FinalAnswer),
    Early(EarlyText),
}

impl TurnText {
    /// The one place that types what a turn said. `None` when the turn said
    /// nothing usable.
    pub fn from_turn(result: &TurnResult) -> Option<TurnText> {
        let reply = result
            .reply
            .as_deref()
            .filter(|reply| !reply.trim().is_empty())?;
        if turn_ended_final(result) {
            Some(TurnText::Final(FinalAnswer(reply.to_owned())))
        } else {
            Some(TurnText::Early(EarlyText(reply.to_owned())))
        }
    }

    /// The stored form: `early` is the mark that travels beside the text. A
    /// row without the mark counts as early.
    pub fn from_stored(reply: String, early: Option<bool>) -> TurnText {
        if early == Some(false) {
            TurnText::Final(FinalAnswer(reply))
        } else {
            TurnText::Early(EarlyText(reply))
        }
    }

    pub fn is_final(&self) -> bool {
        matches!(self, TurnText::Final(_))
    }

    pub fn final_answer(self) -> Option<FinalAnswer> {
        match self {
            TurnText::Final(answer) => Some(answer),
            TurnText::Early(_) => None,
        }
    }

    pub fn early_text(self) -> Option<EarlyText> {
        match self {
            TurnText::Final(_) => None,
            TurnText::Early(early) => Some(early),
        }
    }
}

impl FinalAnswer {
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl EarlyText {
    pub fn text(&self) -> &str {
        &self.0
    }

    /// The unfinished turn as a quotation: every directive line is quoted,
    /// so no reader can act on it. The framing around it names the turn as
    /// unfinished where it is shown.
    pub fn quoted(&self) -> String {
        crate::directive_lines::quote_embedded_directives(&self.0)
    }
}

#[cfg(test)]
mod turn_text_tests {
    use super::*;

    fn result(ok: bool, status: TurnStatus, reply: Option<&str>) -> TurnResult {
        TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok,
            status,
            reply: reply.map(str::to_owned),
            reason: None,
            turn_id: "turn".into(),
            runtime_session_id: String::new(),
            request_message_ids: Vec::new(),
            addressed_message_ids: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            os_error_code: None,
            cleanup: crate::turn_contract::CleanupStatus::CleanupUnconfirmed,
            usage: None,
        }
    }

    #[test]
    fn only_a_completed_turn_is_a_final_answer() {
        for name in ["completed", "failed", "timed_out", "cancelled"] {
            for ok in [false, true] {
                let typed = TurnText::from_turn(&result(
                    ok,
                    match name {
                        "completed" => TurnStatus::Completed,
                        "failed" => TurnStatus::Failed,
                        "timed_out" => TurnStatus::TimedOut,
                        _ => TurnStatus::Cancelled,
                    },
                    Some("VERDICT PASS t: x"),
                ));
                match (ok, name) {
                    (true, "completed") => {
                        assert!(matches!(typed, Some(TurnText::Final(_))), "{ok:?} {name}")
                    }
                    _ => assert!(matches!(typed, Some(TurnText::Early(_))), "{ok:?} {name}"),
                }
            }
        }
        assert!(TurnText::from_turn(&result(true, TurnStatus::Completed, None)).is_none());
        assert!(TurnText::from_turn(&result(true, TurnStatus::Completed, Some("  \n "))).is_none());
    }

    #[test]
    fn a_row_without_the_mark_counts_as_early() {
        assert!(TurnText::from_stored("x".into(), Some(false)).is_final());
        assert!(!TurnText::from_stored("x".into(), Some(true)).is_final());
        assert!(!TurnText::from_stored("x".into(), None).is_final());
    }

    #[test]
    fn the_quotation_inerts_directives_and_keeps_other_text() {
        let early = match TurnText::from_stored("VERDICT PASS t: draft\nplain words".into(), None) {
            TurnText::Early(early) => early,
            TurnText::Final(_) => panic!("unmarked row is early"),
        };
        assert_eq!(early.quoted(), "> VERDICT PASS t: draft\nplain words");
        let early = match TurnText::from_stored("xxxx".into(), None) {
            TurnText::Early(early) => early,
            TurnText::Final(_) => panic!("unmarked row is early"),
        };
        assert_eq!(early.quoted(), "xxxx");
    }
}
