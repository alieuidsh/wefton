pub fn report_receiver(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    authorize: Option<std::sync::Arc<crate::read_query::SourceAuthorization>>,
) -> Result<
    std::sync::Arc<crate::report_service::ReportService>,
    wefton_foundation::core_error::WeftonError,
> {
    let reads = std::sync::Arc::new(crate::read_state::read_state(state.state.clone()));
    let health = std::sync::Arc::new(crate::health::health_episodes(
        state.state.clone(),
        services.clone(),
    ));
    let hold_state = state.state.clone();
    let barrier = state.data_dir.join("locks/audit-obligations.lock");
    let clock = execution.clock.clone();
    let clear = std::sync::Arc::new(
        move |pool: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
            let observed = u64::try_from(
                observed
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| wefton_foundation::core_error::WeftonError {
                        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                        message: "Invalid clock / 時鐘無效".into(),
                        details: Default::default(),
                    })?
                    .as_millis(),
            )
            .unwrap_or(u64::MAX);
            let elapsed = clock.elapsed_origin();
            let mut budget = wefton_state_ports::audit::AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 64,
                max_steps: 512,
                max_elapsed: std::time::Duration::from_secs(10),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: std::time::Duration::ZERO,
            };
            let mut relay = || {
                wefton_state_ports::audit::relay_audit_obligations(
                    hold_state.as_ref(),
                    &barrier,
                    None,
                    &wefton_foundation::redact::held_value_registry(),
                    &mut budget,
                    elapsed.as_ref(),
                )
            };
            crate::runtime_holds::clear_after_reading(
                hold_state.store(),
                pool,
                observed,
                &mut relay,
            )?;
            Ok(())
        },
    );
    let mut query = crate::read_query::read_query(
        services.clone(),
        execution.backend.clone(),
        reads.clone(),
        health,
    )
    .with_hold_clear(services.clone(), clear);
    query.authorize = authorize;
    let budget = std::sync::Arc::new(crate::budget::budget_ledger(
        state.state.clone(),
        services.clone(),
        services.clone(),
    ));
    let receipts = std::sync::Arc::new(crate::accounting::receipt_store(state.state.clone()));
    Ok(std::sync::Arc::new(crate::report_service::report_service(
        state.state.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        receipts,
        budget,
        std::sync::Arc::new(query),
    )))
}
