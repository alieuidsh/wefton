//! One rule for per-runtime outcomes.
//!
//! Setup, fetch, the program updates, doctor and the first project open all
//! settle the same way: a run for named programs succeeds when every named
//! program is ready, and a run without a name succeeds when at least one
//! program is ready. What is wrong with the others is told in one line each,
//! in both languages, with the command that helps. An error that concerns
//! ALL programs (no signed list, no space, a folder that is not writable)
//! stays an error and never becomes a row.

/// One program's outcome, as the rule reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeOutcome {
    pub(crate) runtime: String,
    pub(crate) ready: bool,
    /// Set only for a program that was tried and failed.
    pub(crate) failed: bool,
    pub(crate) reason: Option<String>,
    pub(crate) detail: Option<String>,
}

impl RuntimeOutcome {
    pub(crate) fn ready(runtime: &str) -> Self {
        Self {
            runtime: runtime.to_owned(),
            ready: true,
            failed: false,
            reason: None,
            detail: None,
        }
    }

    pub(crate) fn failed(runtime: &str, reason: Option<&str>, detail: Option<&str>) -> Self {
        Self {
            runtime: runtime.to_owned(),
            ready: false,
            failed: true,
            reason: reason.map(str::to_owned),
            detail: detail.map(str::to_owned),
        }
    }

    /// Tried neither way (skipped, unknown): never fails the run by itself.
    /// Admission and the probe own those; this step only judges failures.
    pub(crate) fn other(runtime: &str) -> Self {
        Self {
            runtime: runtime.to_owned(),
            ready: false,
            failed: false,
            reason: None,
            detail: None,
        }
    }
}

/// One failure line, in both languages, carrying its helping command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SettleLine {
    pub(crate) en: String,
    pub(crate) zh: String,
}

/// The settled run: whether it is ok, which named programs failed, and
/// one line per failed other program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settlement {
    pub(crate) ok: bool,
    pub(crate) failed_named: Vec<String>,
    pub(crate) failed_other: Vec<String>,
    pub(crate) lines: Vec<SettleLine>,
}

/// The helping command for a failed program: a missing program is fetched,
/// a refused one is set up again, a program without a sign-in is logged in.
pub(crate) fn help_command(runtime: &str, reason: Option<&str>) -> String {
    use super::readiness::{Need, decide};
    let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    let need = match reason.unwrap_or_default() {
        "not_signed_in" | "signin_missing" | "login_missing" | "human_login_required"
            if super::setup_flow::login_tool_name(&id).is_some() =>
        {
            Need::Login(id)
        }
        "refused"
        | "unverified"
        | wefton_contracts::runtime_list::LIST_EXPIRED
        | wefton_contracts::runtime_list::LIST_REJECTED
        | wefton_contracts::runtime_list::LAUNCH_UNVERIFIED => Need::Refresh(id),
        _ => Need::Missing(id),
    };
    decide(need, None).command
}

/// One failure line in both languages, with the command that helps.
pub(crate) fn failure_line(outcome: &RuntimeOutcome) -> SettleLine {
    let why = outcome.reason.as_deref().unwrap_or("failed");
    let command = help_command(&outcome.runtime, outcome.reason.as_deref());
    SettleLine {
        en: format!("{}: {why}. Next: {command}", outcome.runtime),
        zh: format!("{}：{why}。下一步：{command}", outcome.runtime),
    }
}

/// Whether this fault concerns ALL programs, so it stays an error: no
/// signed list, no space, or a folder that is not writable. Per-program
/// faults (a missing vendor, a refused list entry, a blocked download)
/// are rows, never this.
pub(crate) fn is_global_fault(reason: &str, detail: &str) -> bool {
    const GLOBAL: [&str; 8] = [
        "no_signed_list",
        "signed_list_missing",
        "list_unavailable",
        "no_space",
        "disk_full",
        "not_writable",
        "read_only",
        "inventory_changed",
    ];
    let haystack = format!("{reason} {detail}").to_lowercase();
    GLOBAL.iter().any(|needle| haystack.contains(needle))
}

/// Settles per-program outcomes by the one rule.
///
/// * Named programs: ok when none that the person named failed. The
///   failures of the others become lines, never the verdict.
/// * No name: ok when at least one program is ready, or when nothing
///   failed at all (idle runs stay green as before).
pub(crate) fn settle_runtime_outcomes(named: &[String], rows: &[RuntimeOutcome]) -> Settlement {
    let any_ready = rows.iter().any(|row| row.ready);
    let failed_named: Vec<String> = if named.is_empty() {
        Vec::new()
    } else {
        named
            .iter()
            .filter(|id| rows.iter().any(|row| &row.runtime == *id && row.failed))
            .cloned()
            .collect()
    };
    let failed_other: Vec<String> = rows
        .iter()
        .filter(|row| {
            row.failed && (named.is_empty() || !named.iter().any(|id| id == &row.runtime))
        })
        .map(|row| row.runtime.clone())
        .collect();
    let lines: Vec<SettleLine> = rows
        .iter()
        .filter(|row| {
            row.failed && (named.is_empty() || !named.iter().any(|id| id == &row.runtime))
        })
        .map(failure_line)
        .collect();
    let any_failed = rows.iter().any(|row| row.failed);
    let ok = if named.is_empty() {
        any_ready || !any_failed
    } else {
        failed_named.is_empty()
    };
    Settlement {
        ok,
        failed_named,
        failed_other,
        lines,
    }
}

/// A models-sync row as the rule reads it. Fresh and skipped rows are
/// emitted only for READY runtimes, just like probed rows.
pub(crate) fn from_sync_rows(
    rows: &[wefton_feature_ports::models::RuntimeSyncOutcome],
) -> Vec<RuntimeOutcome> {
    rows.iter()
        .map(|row| match row.status.as_str() {
            "probed" | "fresh" | "skipped" => RuntimeOutcome::ready(&row.runtime),
            "failed" => {
                RuntimeOutcome::failed(&row.runtime, row.reason.as_deref(), row.detail.as_deref())
            }
            _ => RuntimeOutcome::other(&row.runtime),
        })
        .collect()
}

/// The `setup fetch` exit code by the one rule: every requested id is
/// named, so any failure is the verdict. Each id's own lines are
/// already printed; the settlement only decides 0 or 1.
pub(crate) fn fetch_exit_code(named: &[String], rows: &[RuntimeOutcome]) -> i32 {
    i32::from(!settle_runtime_outcomes(named, rows).ok)
}

/// Settles a models sync for the setup models step: `targets` are the
/// `--runtime` ids of this run (empty when none was given). Ok carries
/// one line per failed other program, in both languages, with the
/// helping command. A global fault with no per-program row, and the
/// idle "no READY runtime plugin could be run" case, keep their old
/// meaning: the first stays an error, the second stays green.
pub(crate) fn settle_models_sync(
    targets: &[String],
    summary: &wefton_feature_ports::models::ModelSyncSummary,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    // No space, no signed list, an unwritable folder: concerns ALL
    // programs, so it stays an error even for a named setup whose
    // own program synced.
    if let Some(error) = summary.error.as_deref()
        && error != "no READY runtime plugin could be run"
        && is_global_fault(error, "")
    {
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: error.to_owned(),
            details: Default::default(),
        });
    }
    let rows = from_sync_rows(&summary.runtimes);
    let settled = settle_runtime_outcomes(targets, &rows);
    if !settled.ok {
        let ids = if targets.is_empty() {
            &settled.failed_other
        } else {
            &settled.failed_named
        };
        let failures: Vec<String> = ids
            .iter()
            .filter_map(|id| rows.iter().find(|row| &row.runtime == id))
            .map(|row| {
                format!(
                    "{}: {} ({})",
                    row.runtime,
                    row.reason.as_deref().unwrap_or("failed"),
                    row.detail.as_deref().unwrap_or("")
                )
            })
            .collect();
        let message = if failures.is_empty() {
            summary
                .error
                .clone()
                .unwrap_or_else(|| "model sync failed".to_owned())
        } else {
            failures.join("; ")
        };
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message,
            details: Default::default(),
        });
    }
    if let Some(error) = summary.error.as_deref()
        && error != "no READY runtime plugin could be run"
        && !rows.iter().any(|row| row.failed)
    {
        // A fault with no per-program row stays an error.
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: error.to_owned(),
            details: Default::default(),
        });
    }
    Ok(settled
        .lines
        .iter()
        .take(8)
        .map(|line| format!("{} / {}", line.en, line.zh))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn named_good_with_other_broken_is_ok_with_one_line() {
        let rows = vec![
            RuntimeOutcome::ready("openai.codex"),
            RuntimeOutcome::failed("xai.grok", Some("missing_binary"), None),
        ];
        let settled = settle_runtime_outcomes(&named(&["openai.codex"]), &rows);
        assert!(settled.ok);
        assert_eq!(settled.failed_named, Vec::<String>::new());
        assert_eq!(settled.failed_other, vec!["xai.grok".to_string()]);
        assert_eq!(settled.lines.len(), 1);
        assert!(settled.lines[0].en.contains("xai.grok"));
        assert!(
            settled.lines[0]
                .en
                .contains("wefton setup fetch --runtime xai.grok")
        );
        assert!(settled.lines[0].zh.contains("xai.grok"));
        assert!(
            settled.lines[0]
                .zh
                .contains("wefton setup fetch --runtime xai.grok")
        );
    }

    #[test]
    fn named_broken_is_an_error() {
        let rows = vec![
            RuntimeOutcome::ready("openai.codex"),
            RuntimeOutcome::failed("xai.grok", Some("checksum_mismatch"), None),
        ];
        let settled = settle_runtime_outcomes(&named(&["xai.grok"]), &rows);
        assert!(!settled.ok);
        assert_eq!(settled.failed_named, vec!["xai.grok".to_string()]);
        assert!(settled.lines.is_empty());
    }

    #[test]
    fn unnamed_with_one_ready_is_ok() {
        let rows = vec![
            RuntimeOutcome::ready("openai.codex"),
            RuntimeOutcome::failed("xai.grok", Some("network_refused"), None),
        ];
        let settled = settle_runtime_outcomes(&[], &rows);
        assert!(settled.ok);
        assert_eq!(settled.lines.len(), 1);
    }

    #[test]
    fn unnamed_all_broken_is_an_error() {
        let rows = vec![
            RuntimeOutcome::failed("openai.codex", Some("missing_binary"), None),
            RuntimeOutcome::failed("xai.grok", Some("missing_binary"), None),
        ];
        let settled = settle_runtime_outcomes(&[], &rows);
        assert!(!settled.ok);
        assert_eq!(settled.lines.len(), 2);
    }

    #[test]
    fn idle_unnamed_stays_ok() {
        let settled = settle_runtime_outcomes(&[], &[]);
        assert!(settled.ok);
        let settled = settle_runtime_outcomes(&[], &[RuntimeOutcome::other("openai.codex")]);
        assert!(settled.ok);
    }

    #[test]
    fn named_unknown_row_is_not_a_failure() {
        // Admission owns missing rows; the sync step judges only failures.
        let settled = settle_runtime_outcomes(&named(&["openai.codex"]), &[]);
        assert!(settled.ok);
    }

    #[test]
    fn global_faults_are_detected() {
        assert!(is_global_fault("no_space", ""));
        assert!(is_global_fault("write_failed", "disk_full"));
        assert!(is_global_fault("", "folder not_writable"));
        assert!(is_global_fault("list_unavailable", ""));
        assert!(!is_global_fault("missing_binary", ""));
        assert!(!is_global_fault("checksum_mismatch", ""));
        assert!(!is_global_fault("network_refused", ""));
    }

    #[test]
    fn help_commands_point_at_the_fix() {
        assert_eq!(
            help_command("openai.codex", Some("missing_binary")),
            "wefton setup fetch --runtime openai.codex"
        );
        assert_eq!(
            help_command(
                "xai.grok",
                Some(wefton_contracts::runtime_list::LIST_EXPIRED)
            ),
            "wefton setup --runtime xai.grok"
        );
        assert_eq!(
            help_command("openai.codex", Some("not_signed_in")),
            "wefton login codex"
        );
    }

    #[test]
    fn fetch_exit_needs_every_named_id() {
        let rows = vec![
            RuntimeOutcome::ready("openai.codex"),
            RuntimeOutcome::failed("xai.grok", Some("missing_binary"), None),
        ];
        assert_eq!(
            fetch_exit_code(&named(&["openai.codex", "xai.grok"]), &rows),
            1
        );
        assert_eq!(fetch_exit_code(&named(&["openai.codex"]), &rows), 0);
    }

    fn summary(
        error: Option<&str>,
        runtimes: Vec<wefton_feature_ports::models::RuntimeSyncOutcome>,
    ) -> wefton_feature_ports::models::ModelSyncSummary {
        use wefton_feature_ports::models::{ModelSyncSummary, SyncCounts};
        ModelSyncSummary {
            counts: SyncCounts {
                added: 0,
                updated: 0,
                unchanged: 0,
                not_supported: 0,
                failed: 0,
            },
            applied: true,
            error: error.map(str::to_owned),
            missing: Vec::new(),
            runtimes,
        }
    }

    fn sync_row(
        runtime: &str,
        status: &str,
        reason: Option<&str>,
    ) -> wefton_feature_ports::models::RuntimeSyncOutcome {
        wefton_feature_ports::models::RuntimeSyncOutcome {
            runtime: runtime.to_owned(),
            status: status.to_owned(),
            models: 0,
            reason: reason.map(str::to_owned),
            detail: None,
        }
    }

    #[test]
    fn models_named_good_with_other_broken_is_ok_with_line() {
        // The reported fault: the joined error named another program.
        let got = settle_models_sync(
            &named(&["openai.codex"]),
            &summary(
                Some("xai.grok: missing_binary ()"),
                vec![
                    sync_row("openai.codex", "probed", None),
                    sync_row("xai.grok", "failed", Some("missing_binary")),
                ],
            ),
        )
        .expect("named ready program settles ok");
        assert_eq!(got.len(), 1);
        assert!(got[0].contains("xai.grok: missing_binary"));
        assert!(got[0].contains("wefton setup fetch --runtime xai.grok"));
        assert!(got[0].contains("下一步"));
    }

    #[test]
    fn models_named_broken_is_an_error_naming_it() {
        let error = settle_models_sync(
            &named(&["xai.grok"]),
            &summary(
                Some("xai.grok: checksum_mismatch ()"),
                vec![
                    sync_row("openai.codex", "probed", None),
                    sync_row("xai.grok", "failed", Some("checksum_mismatch")),
                ],
            ),
        )
        .expect_err("named broken program fails");
        assert!(error.message.contains("xai.grok: checksum_mismatch"));
        assert!(!error.message.contains("openai.codex"));
    }

    #[test]
    fn models_unnamed_with_one_ready_is_ok() {
        let got = settle_models_sync(
            &[],
            &summary(
                Some("xai.grok: network_refused ()"),
                vec![
                    sync_row("openai.codex", "probed", None),
                    sync_row("xai.grok", "failed", Some("network_refused")),
                ],
            ),
        )
        .expect("one ready program settles ok");
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn review_fresh_ready_with_other_failed_succeeds() {
        for status in ["fresh", "skipped"] {
            let got = settle_models_sync(
                &[],
                &summary(
                    Some("xai.grok: network_refused ()"),
                    vec![
                        sync_row("openai.codex", status, Some("ready")),
                        sync_row("xai.grok", "failed", Some("network_refused")),
                    ],
                ),
            );
            assert!(
                got.is_ok(),
                "a {status} ready runtime should suffice: {got:?}"
            );
        }
    }

    #[test]
    fn models_all_broken_is_an_error() {
        let error = settle_models_sync(
            &[],
            &summary(
                Some("openai.codex: missing_binary (); xai.grok: missing_binary ()"),
                vec![
                    sync_row("openai.codex", "failed", Some("missing_binary")),
                    sync_row("xai.grok", "failed", Some("missing_binary")),
                ],
            ),
        )
        .expect_err("all broken fails");
        assert!(error.message.contains("openai.codex"));
        assert!(error.message.contains("xai.grok"));
    }

    #[test]
    fn models_no_space_stays_an_error_for_named_setup() {
        let error = settle_models_sync(
            &named(&["openai.codex"]),
            &summary(
                Some("write policy: no_space left"),
                vec![sync_row("openai.codex", "probed", None)],
            ),
        )
        .expect_err("no space stays an error");
        assert!(error.message.contains("no_space"));
    }

    #[test]
    fn models_idle_stays_green() {
        let got = settle_models_sync(
            &[],
            &summary(Some("no READY runtime plugin could be run"), Vec::new()),
        )
        .expect("idle stays green");
        assert!(got.is_empty());
    }

    #[test]
    fn sync_row_statuses_map() {
        use wefton_feature_ports::models::RuntimeSyncOutcome as SyncRow;
        let rows = vec![
            SyncRow {
                runtime: "a.b".into(),
                status: "probed".into(),
                models: 1,
                reason: None,
                detail: None,
            },
            SyncRow {
                runtime: "c.d".into(),
                status: "failed".into(),
                models: 0,
                reason: Some("nope".into()),
                detail: Some("why".into()),
            },
            SyncRow {
                runtime: "e.f".into(),
                status: "skipped".into(),
                models: 0,
                reason: Some("no_discovery_command".into()),
                detail: None,
            },
        ];
        let out = from_sync_rows(&rows);
        assert_eq!(out[0], RuntimeOutcome::ready("a.b"));
        assert_eq!(
            out[1],
            RuntimeOutcome::failed("c.d", Some("nope"), Some("why"))
        );
        assert_eq!(out[2], RuntimeOutcome::ready("e.f"));
    }
}
