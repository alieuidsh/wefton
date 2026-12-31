//! Batch selection for gated integration.
//!
//! Pure decisions over supplied queue snapshots: ordering by user priority
//! then enqueue sequence, line-budget prefix fill, and singleton isolation
//! for oversized rows. Measurement (git diff) and persistence live with the
//! caller; this module only decides which ready rows form the next batch.

/// One ready queue row offered for selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueCandidate {
    /// Task identifier.
    pub task: String,
    /// User priority flag (true sorts first).
    pub priority: bool,
    /// Stable enqueue sequence (lower sorts first).
    pub sequence: u64,
    /// Measured changed lines (additions plus deletions).
    pub lines: u64,
    /// Unquantifiable change (binary or mode-only entries): the line count
    /// is a lower bound, so the row always runs alone.
    pub singleton: bool,
}

/// A row deferred from the current batch with a stable reason code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deferred {
    /// Task identifier.
    pub task: String,
    /// Stable reason code (never parsed; mapped to bilingual text by caller).
    pub reason: String,
}

/// Default line budget when project policy does not set one.
pub const DEFAULT_LINE_BUDGET: u64 = 4000;

/// Select the next batch from ready candidates under a line budget.
///
/// Ordering: isolated ready rows (singleton unquantifiable rows, then rows
/// with lines above budget) outrank all small rows; among isolated rows the
/// winner is by priority then sequence then task ID and runs alone.
/// Otherwise small rows sort by priority first, then sequence, then task
/// ID, and the longest prefix fitting the budget (including equality) is
/// taken; the first overflow stops selection without backfill. Empty
/// deltas (zero lines) are deferred for explicit no-change handling. A
/// zero budget defers everything.
pub fn select_prefix(
    candidates: &[QueueCandidate],
    budget: u64,
) -> (Vec<QueueCandidate>, Vec<Deferred>) {
    if budget == 0 {
        let deferred = candidates
            .iter()
            .map(|row| Deferred {
                task: row.task.clone(),
                reason: "budget_invalid".to_string(),
            })
            .collect();
        return (Vec::new(), deferred);
    }
    let mut empty = Vec::new();
    let mut large = Vec::new();
    let mut small = Vec::new();
    for row in candidates {
        if row.lines == 0 && !row.singleton {
            empty.push(row);
        } else if row.singleton || row.lines > budget {
            large.push(row);
        } else {
            small.push(row);
        }
    }
    let mut deferred: Vec<Deferred> = empty
        .iter()
        .map(|row| Deferred {
            task: row.task.clone(),
            reason: "no_change".to_string(),
        })
        .collect();
    if !large.is_empty() {
        large.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.sequence.cmp(&b.sequence))
                .then_with(|| a.task.cmp(&b.task))
        });
        let winner = (*large[0]).clone();
        for row in large.iter().skip(1) {
            deferred.push(Deferred {
                task: row.task.clone(),
                reason: "large_deferred".to_string(),
            });
        }
        // Small rows wait while a large row runs alone; keep their relative
        // order stable for the next plan.
        small.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.sequence.cmp(&b.sequence))
                .then_with(|| a.task.cmp(&b.task))
        });
        for row in small {
            deferred.push(Deferred {
                task: row.task.clone(),
                reason: "large_first".to_string(),
            });
        }
        // Keep deferred deterministic: large-deferred first, then small, with
        // empty-delta rows first (already pushed). Sort by task for stability
        // within each reason group? Preserve insertion: empty, large, small.
        return (vec![winner], deferred);
    }
    small.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.sequence.cmp(&b.sequence))
            .then_with(|| a.task.cmp(&b.task))
    });
    let mut members = Vec::new();
    let mut used: u64 = 0;
    let mut overflowed = false;
    for row in small {
        if overflowed {
            deferred.push(Deferred {
                task: row.task.clone(),
                reason: "budget_overflow".to_string(),
            });
            continue;
        }
        match used.checked_add(row.lines) {
            Some(next) if next <= budget => {
                used = next;
                members.push((*row).clone());
            }
            _ => {
                overflowed = true;
                deferred.push(Deferred {
                    task: row.task.clone(),
                    reason: "budget_overflow".to_string(),
                });
            }
        }
    }
    (members, deferred)
}

/// True when a measured row exceeds the budget and must run alone.
pub fn is_large(lines: u64, budget: u64) -> bool {
    budget > 0 && lines > budget
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(task: &str, priority: bool, sequence: u64, lines: u64) -> QueueCandidate {
        QueueCandidate {
            task: task.to_string(),
            priority,
            sequence,
            lines,
            singleton: false,
        }
    }

    fn singleton(task: &str, sequence: u64, lines: u64) -> QueueCandidate {
        QueueCandidate {
            task: task.to_string(),
            priority: false,
            sequence,
            lines,
            singleton: true,
        }
    }

    #[test]
    fn prefix_includes_equality_and_stops_without_backfill() {
        let rows = vec![
            row("a", false, 1, 2500),
            row("b", false, 2, 1500),
            row("c", false, 3, 200),
        ];
        let (members, deferred) = select_prefix(&rows, 4000);
        assert_eq!(
            members.iter().map(|r| r.task.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert_eq!(deferred.len(), 1);
        assert_eq!(deferred[0].task, "c");
        assert_eq!(deferred[0].reason, "budget_overflow");
    }

    #[test]
    fn priority_outranks_sequence_and_task_id_breaks_ties() {
        let rows = vec![
            row("b", false, 1, 100),
            row("a", true, 9, 100),
            row("c", false, 1, 100),
        ];
        let (members, _) = select_prefix(&rows, 4000);
        assert_eq!(
            members.iter().map(|r| r.task.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn large_row_runs_alone_ahead_of_priority() {
        let rows = vec![
            row("small-prio", true, 1, 100),
            row("large", false, 2, 4001),
            row("small", false, 3, 100),
        ];
        let (members, deferred) = select_prefix(&rows, 4000);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].task, "large");
        assert_eq!(deferred.len(), 2);
    }

    #[test]
    fn empty_delta_defers_for_no_change() {
        let rows = vec![row("e", false, 1, 0), row("a", false, 2, 100)];
        let (members, deferred) = select_prefix(&rows, 4000);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].task, "a");
        assert!(deferred.iter().any(|d| d.reason == "no_change"));
    }

    #[test]
    fn zero_budget_defers_everything() {
        let rows = vec![row("a", false, 1, 10)];
        let (members, deferred) = select_prefix(&rows, 0);
        assert!(members.is_empty());
        assert_eq!(deferred[0].reason, "budget_invalid");
    }

    #[test]
    fn singleton_row_runs_alone_despite_small_count() {
        let rows = vec![
            row("text", false, 1, 100),
            singleton("binary", 2, 1),
            row("text2", false, 3, 100),
        ];
        let (members, deferred) = select_prefix(&rows, 4000);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].task, "binary");
        assert_eq!(deferred.len(), 2);
    }
}
