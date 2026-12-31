#[cfg(test)]
mod projection_tables {
    use wefton_contracts::usage_records::{
        QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus, ReadingCompleteness,
        ReadingValidity, ResetSemantics, UsageBinding, UsageBindingHealth, UsageReadSnapshot,
        UsageSourceEvidence,
    };
    use wefton_foundation::core_error::{ErrorCode, WeftonError};

    fn binding() -> UsageBinding {
        UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: "rt".into(),
            opaque_source_binding: "bind".into(),
            pool_model_associations: Vec::new(),
            selected_at: std::time::UNIX_EPOCH,
            assigned_at: None,
            statuses: Default::default(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        }
    }

    fn reading() -> QuotaReading {
        QuotaReading {
            quota: QuotaIdentity {
                project_id: "p".into(),
                runtime_or_route_id: "rt".into(),
                opaque_source_id: "bind".into(),
                pool: "pool".into(),
                window: "short".into(),
                model_scope: None,
            },
            record_id: "r1".into(),
            sequence: 1,
            observed_at_utc: std::time::UNIX_EPOCH,
            used_percent: Some(20.0),
            remaining_percent: Some(80.0),
            reset_at_utc: None,
            reset_semantics: ResetSemantics::FixedReset,
            quota_episode_id: "e1".into(),
            source_evidence: UsageSourceEvidence {
                source_id: "bind".into(),
                source_version: None,
                runtime_version: None,
                probed_at: None,
                evidence_refs: Vec::new(),
            },
            basis: None,
            completeness: ReadingCompleteness::Complete,
            validity: ReadingValidity::Valid,
            reason: None,
            history_incomplete: false,
        }
    }

    fn snapshot(status: ReadAttemptStatus, readings: Vec<QuotaReading>) -> UsageReadSnapshot {
        snapshot_with_last_good(status, readings, Vec::new())
    }

    fn snapshot_with_last_good(
        status: ReadAttemptStatus,
        readings: Vec<QuotaReading>,
        last_good: Vec<QuotaReading>,
    ) -> UsageReadSnapshot {
        UsageReadSnapshot {
            binding: binding(),
            readings,
            last_good_readings: last_good,
            attempts: Vec::new(),
            health: UsageBindingHealth {
                project_id: "p".into(),
                opaque_source_binding: "bind".into(),
                latest_attempt: ReadAttempt {
                    attempt_id: "a".into(),
                    observed_at_utc: std::time::UNIX_EPOCH,
                    status,
                    reason: None,
                },
                last_success_at: None,
                failure_episode_id: None,
            },
            history: Vec::new(),
            unknown_blocking_windows: Vec::new(),
            applicability_known: true,
            effective_check_minutes: 30,
            observed_at_utc: std::time::UNIX_EPOCH,
        }
    }

    fn refusal(reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(reason.into()),
            )]
            .into(),
        }
    }

    #[test]
    fn empty_selection_exits_zero() {
        let snapshots: Vec<UsageReadSnapshot> = Vec::new();
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(0)
        );
    }

    #[test]
    fn failed_only_exits_one() {
        let snapshots = vec![snapshot(ReadAttemptStatus::Failed, Vec::new())];
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(1)
        );
    }

    #[test]
    fn cached_last_good_only_still_exits_one() {
        let snapshots = vec![snapshot_with_last_good(
            ReadAttemptStatus::Failed,
            Vec::new(),
            vec![reading()],
        )];
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(1)
        );
    }

    #[test]
    fn partial_current_read_exits_zero() {
        let snapshots = vec![snapshot(ReadAttemptStatus::Partial, vec![reading()])];
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(0)
        );
    }

    #[test]
    fn mixed_failure_and_current_success_exits_zero() {
        let snapshots = vec![
            snapshot(ReadAttemptStatus::Failed, Vec::new()),
            snapshot(ReadAttemptStatus::Success, vec![reading()]),
        ];
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(0)
        );
    }

    #[test]
    fn success_without_readings_exits_zero() {
        let snapshots = vec![snapshot(ReadAttemptStatus::Success, Vec::new())];
        assert_eq!(
            crate::report_service::usage_exit_code(Ok(snapshots.as_slice())),
            Ok(0)
        );
    }

    #[test]
    fn error_input_propagates_the_typed_error() {
        let error = refusal("usage_project_context_unavailable");
        assert_eq!(
            crate::report_service::usage_exit_code(Err(&error)),
            Err(error)
        );
    }

    #[test]
    fn strict_truth_table() {
        use crate::report_service::strict_exit_code;
        assert_eq!(strict_exit_code(Ok(false), false), Ok(0));
        assert_eq!(strict_exit_code(Ok(true), false), Ok(0));
        assert_eq!(strict_exit_code(Ok(false), true), Ok(0));
        assert_eq!(strict_exit_code(Ok(true), true), Ok(1));
        // USAGE-01: usage_report and usage_alerts now succeed; the
        // error-propagation arm is exercised with the still-deferred
        // budget path instead.
        let error = refusal("usage_budget_report_not_in_first_release");
        assert_eq!(
            strict_exit_code(Err(error.clone()), false),
            Err(error.clone())
        );
        assert_eq!(strict_exit_code(Err(error.clone()), true), Err(error));
    }
}
