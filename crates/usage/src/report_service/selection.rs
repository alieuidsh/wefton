//! Read the project's evidence once. A reservation dates an attempt, the
//! host records its result, and compaction has its own receipt and counters.
use super::*;
use std::time::SystemTime;
use wefton_state_ports::store::StatePorts;

#[derive(PartialEq)]
enum Source {
    Run,
    Task,
    Compaction,
    Reservation,
}

pub(super) struct Entry {
    pub receipt: AccountingReceipt,
    turn: String,
    messages: Vec<String>,
    source: Source,
}

pub(super) struct Usage {
    pub rows: Vec<Entry>,
    pub diagnostics: Vec<String>,
    pub cutoff: Option<SystemTime>,
}

pub(super) fn observed(receipt: &AccountingReceipt) -> bool {
    receipt.observations.iter().any(|obs| {
        let c = &obs.counts;
        c.input.is_some()
            || c.output.is_some()
            || c.total.is_some()
            || c.cache_read.is_some()
            || c.cache_write.is_some()
            || c.reasoning.is_some()
            || !obs.money.is_empty()
    })
}

pub(super) fn partial(receipt: &AccountingReceipt) -> bool {
    if !observed(receipt) {
        return false;
    }
    let counts = receipt_counts(receipt);
    receipt.ended_at.is_none()
        || counts.input.is_none()
        || counts.output.is_none()
        || counts.total.is_none()
        || receipt
            .observations
            .iter()
            .any(|obs| obs.completeness != ObservationCompleteness::CompleteForDeclaredScope)
        || receipt.reasons.iter().any(|reason| {
            !matches!(
                reason.as_str(),
                "none" | "usage_turn_breakdown_not_recorded"
            )
        })
}

fn from_run(project: &str, turn: RunTurnTokens) -> Entry {
    let observations = turn_observations(&turn);
    // For an undated run only a matched reservation can supply a date.
    // An unplaced run is discarded before selection or projection.
    let mut receipt = AccountingReceipt {
        project_id: project.into(),
        attempt_id: turn.attempt_id.unwrap_or_else(|| turn.turn_id.clone()),
        agent_id: turn.agent_id,
        task_id: match turn.tasks.as_slice() {
            [task] => Some(task.clone()),
            _ => None,
        },
        contributors: if turn.tasks.len() > 1 {
            turn.tasks
        } else {
            Vec::new()
        },
        run_id: turn.run_id,
        runtime: turn.runtime_id,
        started_at: turn.at.unwrap_or(std::time::UNIX_EPOCH),
        ended_at: turn.at,
        revision: turn.revision,
        reasons: Vec::new(),
        observations,
    };
    if !observed(&receipt) {
        receipt.reasons.push("runtime_did_not_report_tokens".into());
    } else if turn.lost_providers > 0 {
        receipt.reasons.push("usage_provider_unreadable".into());
    } else if turn.providers.is_empty() {
        receipt
            .reasons
            .push("usage_turn_breakdown_not_recorded".into());
    }
    Entry {
        receipt,
        turn: turn.turn_id,
        messages: turn.message_ids,
        source: Source::Run,
    }
}

type Identity = (String, String, String);
fn identity(receipt: &AccountingReceipt, id: &str) -> Identity {
    (receipt.agent_id.clone(), receipt.runtime.clone(), id.into())
}

pub(super) fn recorded(
    state: &dyn StatePorts,
    project: &str,
    from: Option<SystemTime>,
    report: Option<(&ReportQuery, &BTreeMap<String, bool>)>,
) -> Result<Usage, WeftonError> {
    let scoped = state.project_store(project)?;
    let history = crate::accounting::history(scoped, project)?;
    let mut diagnostics = history.diagnostics;
    let mut rows = Vec::new();
    for run in load_run_turn_tokens(scoped, project)? {
        if run.at.is_none() && run.message_ids.is_empty() {
            if !diagnostics.iter().any(|s| s == "usage_turn_time_unknown") {
                diagnostics.push("usage_turn_time_unknown".into());
            }
            continue;
        }
        rows.push(from_run(project, run));
    }
    if history.cutoff.is_some_and(|cutoff| {
        cutoff > std::time::UNIX_EPOCH && from.or(history.start).is_some_and(|start| start < cutoff)
    }) {
        diagnostics.push("accounting_history_expired".into());
    }
    let mut turns = BTreeMap::new();
    let mut attempts = BTreeMap::new();
    let mut requests = BTreeMap::new();
    for (i, entry) in rows.iter().enumerate() {
        let r = &entry.receipt;
        turns.insert(identity(r, &entry.turn), i);
        attempts.insert(identity(r, &r.attempt_id), i);
        for message in &entry.messages {
            requests.insert(identity(r, message), i);
        }
    }
    let mut saved_rows = history.rows;
    saved_rows.sort_by_key(|saved| std::cmp::Reverse(saved.receipt.revision));
    for saved in saved_rows {
        let mut r = saved.receipt;
        let compaction = saved.purpose == "compaction";
        if !compaction && saved.purpose != "task" {
            continue;
        }
        if !matches!(saved.outcome.as_str(), "completed" | "success") {
            r.reasons.push(format!("attempt_{}", saved.outcome));
        }
        let mut keys = BTreeSet::new();
        r.observations.retain(|obs| {
            matches!(obs.scope.as_str(), "attempt" | "turn")
                && keys.insert((obs.contract_id.clone(), obs.key.clone()))
        });
        if !observed(&r) {
            r.reasons.push("runtime_did_not_report_tokens".into());
        }
        let turn_key = saved.turn.as_ref().map(|id| identity(&r, id));
        let attempt_key = identity(&r, &r.attempt_id);
        let original = turn_key
            .as_ref()
            .and_then(|key| turns.get(key))
            .or_else(|| attempts.get(&attempt_key))
            .or_else(|| {
                if turn_key.is_some() {
                    return None;
                }
                requests.get(&identity(&r, saved.request.as_ref()?))
            })
            .copied();
        if compaction {
            if let Some(index) = original
                && rows[index].receipt.contributors.len() > 1
            {
                r.task_id = None;
                r.contributors.clone_from(&rows[index].receipt.contributors);
            }
        } else {
            if let Some(index) = original {
                // Prefer the host's observation. A second view can supply a
                // missing measurement but never a second copy of the work.
                let parent = &mut rows[index].receipt;
                if !observed(parent) && observed(&r) {
                    parent.observations = r.observations;
                    parent.reasons = r.reasons;
                }
                continue;
            }
            if let Some(key) = turn_key {
                turns.insert(key, rows.len());
            }
            attempts.insert(attempt_key, rows.len());
            if let Some(message) = &saved.request {
                requests.insert(identity(&r, message), rows.len());
            }
        }
        rows.push(Entry {
            turn: saved.turn.unwrap_or_else(|| r.attempt_id.clone()),
            messages: saved.request.into_iter().collect(),
            receipt: r,
            source: if compaction {
                Source::Compaction
            } else {
                Source::Task
            },
        });
    }
    let mut usage = Usage {
        rows,
        diagnostics,
        cutoff: history.cutoff,
    };
    // Reports also need reservations without an end. A task read can skip
    // the ledger entirely if nothing in this project names a request.
    if report.is_some()
        || usage
            .rows
            .iter()
            .any(|e| e.source != Source::Compaction && !e.messages.is_empty())
    {
        usage.join(state, scoped, project, report);
    }
    Ok(usage)
}

impl Usage {
    pub(super) fn select(&mut self, query: &ReportQuery) -> Vec<AccountingReceipt> {
        let mut selected: Vec<_> = self
            .rows
            .drain(..)
            .filter_map(|row| select_receipt(row.receipt, query))
            .collect();
        selected.sort_by(|a, b| (a.started_at, &a.attempt_id).cmp(&(b.started_at, &b.attempt_id)));
        selected
    }

    fn join(
        &mut self,
        state: &dyn StatePorts,
        scoped: &dyn wefton_state_ports::store::StorePort,
        project: &str,
        report: Option<(&ReportQuery, &BTreeMap<String, bool>)>,
    ) {
        let turns = crate::budget::turn_details_for(state, project).unwrap_or_else(|_| {
            self.diagnostics
                .push("usage_turns_ledger_unreadable".into());
            Vec::new()
        });
        let bindings = if turns
            .iter()
            .any(|turn| turn.runtime == crate::api_route::RUNTIME)
        {
            crate::budget::route_turn_ids(scoped)
        } else {
            BTreeMap::new()
        };
        let mut reservations = Reservations::default();
        for (index, turn) in turns.iter().enumerate() {
            let bound = if turn.runtime == crate::api_route::RUNTIME {
                bindings
                    .get(&crate::budget::AttemptKey {
                        project: project.into(),
                        runtime: turn.runtime.clone(),
                        agent: turn.agent_id.clone(),
                        message: turn.message_id.clone(),
                        attempt: turn.attempt,
                    })
                    .map(String::as_str)
            } else {
                None
            };
            reservations.add(turn, bound, index);
        }
        let recorded = self.rows.len();
        if report.is_some_and(|(q, _)| {
            q.runtime
                .as_ref()
                .is_none_or(|rt| rt == crate::api_route::RUNTIME)
        }) {
            match load_unrecorded_turns(state.store(), project) {
                Ok(pending) => self
                    .rows
                    .extend(pending.into_iter().map(|run| from_run(project, run))),
                Err(_) => self.diagnostics.push("usage_route_turns_unreadable".into()),
            }
        }
        let mut claims = BTreeMap::new();
        for (index, row) in self.rows.iter().enumerate() {
            if row.source == Source::Compaction {
                continue;
            }
            let matches: BTreeSet<_> = row
                .messages
                .iter()
                .filter_map(|id| {
                    let key = (
                        row.receipt.agent_id.as_str(),
                        row.receipt.runtime.as_str(),
                        id.as_str(),
                    );
                    reservations.receipt_for_turn(key, &row.turn)
                })
                .collect();
            if matches.len() != 1 {
                continue;
            }
            if let Some(id) = matches.first() {
                // A durable end supersedes the same in-flight API turn.
                claims
                    .entry(*id)
                    .and_modify(|owner: &mut Option<usize>| {
                        if index < recorded {
                            *owner = None;
                        }
                    })
                    .or_insert(Some(index));
            }
        }
        let owners: BTreeMap<_, _> = claims
            .iter()
            .filter_map(|(id, owner)| owner.map(|i| (i, *id)))
            .collect();
        let mut joined = Vec::new();
        for (index, mut row) in self.rows.drain(..).enumerate() {
            if let Some(id) = owners.get(&index) {
                let turn = &turns[*id];
                row.receipt.attempt_id.clone_from(&turn.id);
                row.receipt.started_at = turn.started_at;
                if row.source == Source::Run && index < recorded {
                    row.receipt.ended_at.get_or_insert(turn.started_at);
                }
            } else if row.source == Source::Run && (!row.messages.is_empty() || index >= recorded) {
                // A mismatched end can't fill another agent's ledger gap.
                continue;
            }
            joined.push(row);
        }
        self.rows = joined;
        let Some((_, has_reading)) = report else {
            return;
        };
        for (index, turn) in turns.into_iter().enumerate() {
            if claims.get(&index).is_some_and(Option::is_some) {
                continue;
            }
            let reason =
                report_token_reason(has_reading.get(&turn.runtime).copied().unwrap_or(false));
            let receipt = AccountingReceipt {
                project_id: project.into(),
                attempt_id: turn.id,
                agent_id: turn.agent_id,
                task_id: None,
                run_id: None,
                runtime: turn.runtime,
                started_at: turn.started_at,
                ended_at: Some(turn.started_at),
                revision: 0,
                contributors: Vec::new(),
                reasons: vec![reason.into()],
                observations: Vec::new(),
            };
            self.rows.push(Entry {
                turn: receipt.attempt_id.clone(),
                messages: Vec::new(),
                receipt,
                source: Source::Reservation,
            });
        }
    }
}

pub(crate) fn token_snapshot(
    state: &dyn StatePorts,
    project: &str,
) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
    use wefton_contracts::usage_records::{
        TokenCompleteness, TokenContribution, TokenCounters, TokenCursor, TokenIntervalCoverage,
        TokenSnapshot,
    };
    let mut contributions = Vec::new();
    let mut reasons = BTreeSet::new();
    let mut observed_at_utc = std::time::UNIX_EPOCH;
    match recorded(state, project, None, None) {
        Err(_) => {
            reasons.insert("usage_records_unreadable".into());
        }
        Ok(usage) => {
            reasons.extend(usage.diagnostics);
            for entry in usage.rows {
                let r = entry.receipt;
                let task_id = match task_allocation(r.task_id.as_deref(), &r.contributors) {
                    TaskAllocation::Task(task) => Some(task),
                    _ => None,
                };
                let c = receipt_counts(&r);
                let number = |value: &Option<String>| value.as_ref().and_then(|s| s.parse().ok());
                let counters = TokenCounters {
                    input_count: number(&c.input),
                    output_count: number(&c.output),
                    cache_read_count: number(&c.cache_read),
                    cache_write_count: number(&c.cache_write),
                    total_count: number(&c.total),
                };
                let committed_at = r.ended_at.unwrap_or(r.started_at);
                observed_at_utc = observed_at_utc.max(committed_at);
                let models: BTreeSet<_> = r
                    .observations
                    .iter()
                    .filter_map(|obs| obs.model.clone())
                    .collect();
                let mut gaps = r
                    .reasons
                    .iter()
                    .filter(|reason| reason.as_str() != "usage_turn_breakdown_not_recorded")
                    .cloned()
                    .collect::<Vec<_>>();
                if partial(&r) {
                    gaps.push("usage_partial".into());
                }
                reasons.extend(gaps.iter().cloned());
                contributions.push(TokenContribution {
                    project_id: project.into(),
                    contribution_id: r.attempt_id.clone(),
                    turn_id: entry.turn,
                    // A revision is local to this observation. No project-wide
                    // cursor exists from which to claim continuous history.
                    cursor: TokenCursor {
                        source_identity: r.attempt_id,
                        sequence: r.revision,
                    },
                    runtime_id: r.runtime,
                    agent_id: r.agent_id,
                    task_id,
                    model_id: if models.len() == 1 {
                        models.into_iter().next()
                    } else {
                        None
                    },
                    event_at: r.started_at,
                    committed_at,
                    reported_total: counters.total_count,
                    completeness: TokenCompleteness {
                        total_unknown: counters.total_count.is_none(),
                        components_complete: counters.input_count.is_some()
                            && counters.output_count.is_some(),
                        coverage_reasons: Vec::new(),
                        other_reasons: gaps,
                        cache_schema: None,
                    },
                    counters,
                });
            }
        }
    }
    let coverage = if contributions.is_empty() {
        if reasons.is_empty() {
            reasons.insert("usage_unavailable".into());
        }
        TokenIntervalCoverage::Unavailable
    } else if !reasons.is_empty() {
        TokenIntervalCoverage::Partial
    } else {
        TokenIntervalCoverage::Complete
    };
    Ok(TokenSnapshot {
        project_id: project.into(),
        contributions,
        coverage,
        reasons: reasons.into_iter().collect(),
        earliest_retained_cursor: None,
        current_cursor: None,
        observed_at_utc,
    })
}
