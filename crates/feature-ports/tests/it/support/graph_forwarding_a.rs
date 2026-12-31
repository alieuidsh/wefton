use super::support::*;

pub(crate) fn forwarding_scalar_part_a(
    h: ServiceHandles,
    owner: &Arc<Owner>,
    mut checks: usize,
) -> (ServiceHandles, usize) {
    macro_rules! check {
        ($tr:path, $method:ident $(, $arg:expr)*) => {{
            let expected = format!("{}::{}:{:?}", stringify!($tr), stringify!($method), ($($arg,)*));
            let result = <ServiceHandles as $tr>::$method(&h $(, $arg)*);
            assert!(error(result) == sentinel(), "owner error preserved");
            let observed = owner.1.lock().expect("record calls").pop();
            assert!(observed.as_deref() == Some(expected.as_str()), "method and arguments preserved");
            assert!(owner.1.lock().expect("record calls").is_empty(), "one owner invocation");
            checks += 1;
        }};
    }
    check!(pr::ProjectService, projects);
    check!(pr::ProjectService, worktrees, "worktrees-project_id-1-0");
    check!(
        pr::ProjectService,
        select_environment,
        "select_environment-project_id-2-0"
    );
    check!(
        pr::ProjectService,
        active_worktree_count,
        "active_worktree_count-project_id-3-0"
    );
    check!(
        pr::ProjectService,
        get_project,
        "get_project-project_id-5-0"
    );
    check!(
        pr::ProjectService,
        effective_project_limits,
        "effective_project_limits-project_id-6-0"
    );
    check!(
        us::UsageService,
        quota_before_turn,
        "quota_before_turn-project_id-7-0",
        "quota_before_turn-actor-7-1",
        &wefton_contracts::model_ids::SeatPool::new(
            "quota_before_turn-runtime-7-2",
            None,
            Some("quota_before_turn-model-7-3"),
            None,
        ),
        true,
        std::time::UNIX_EPOCH
    );
    check!(
        us::UsageService,
        budget_status,
        "budget_status-project_id-8-0",
        "budget_status-actor-8-1"
    );
    check!(
        us::UsageService,
        usage_status,
        "usage_status-project_id-9-0",
        "usage_status-actor-9-1"
    );
    check!(mo::ModelService, catalog);
    check!(
        mo::ModelService,
        provider_identity,
        "provider_identity-provider_id-11-0"
    );
    check!(mo::ModelService, route, "route-model_id-12-0");
    check!(mo::ModelService, cost_policy);
    check!(
        mo::ModelService,
        model_policy,
        Some("model_policy-project_id-14-0")
    );
    check!(pl::PluginService, manifest_inventory);
    check!(pl::PluginService, approve, "approve-plugin_id-16-0");
    check!(pl::PluginService, probe, "probe-plugin_id-17-0");
    check!(
        im::ImageService,
        verify_candidate,
        "verify_candidate-candidate_id-18-0"
    );
    check!(
        im::ImageService,
        project_environment,
        "project_environment-project_id-19-0"
    );
    check!(
        iso::IsolationService,
        credential_context,
        "credential_context-project_id-20-0"
    );
    check!(
        iso::IsolationService,
        egress_plan,
        "egress_plan-project_id-21-0"
    );
    check!(
        iso::IsolationService,
        launch_context,
        "launch_context-project_id-22-0"
    );
    check!(si::SigninService, plan_login, "plan_login-runtime_id-23-0");
    check!(
        si::SigninService,
        login_status,
        "login_status-runtime_id-24-0"
    );
    check!(
        si::SigninService,
        credential_reference,
        "credential_reference-runtime_id-25-0"
    );
    check!(
        si::SigninService,
        earlier_login_store,
        "earlier_login_store-runtime_id-26-0"
    );
    check!(
        me::MessageRecovery,
        settle_message,
        "settle_message-task_id-28-0"
    );
    check!(st::SetupService, confirmed_setup);
    check!(st::SetupService, startup_choices);
    check!(st::SetupService, installation_records);
    check!(st::SetupService, registration_inventory);
    check!(
        st::SetupService,
        read_setup_sandbox,
        Some(std::path::Path::new("read_setup_sandbox-data_dir-33-0")),
        std::path::Path::new("read_setup_sandbox-cwd-33-1"),
        Some("read_setup_sandbox-explicit-33-2")
    );
    check!(po::PolicyService, approval, "approval-action-34-0");
    check!(po::PolicyService, guard, "guard-action-35-0");
    check!(po::PolicyService, presets);
    check!(po::PolicyService, call_policy, "call_policy-preset_id-37-0");
    check!(
        po::PolicyService,
        request_approval,
        "request_approval-project_id-38-0",
        "request_approval-actor-38-1",
        "request_approval-action-38-2",
        Some("request_approval-scope-38-3"),
        "request_approval-rationale-38-4",
        144_u64
    );
    check!(
        po::PolicyService,
        list_approvals,
        "list_approvals-project_id-39-0"
    );
    check!(
        po::PolicyService,
        decide_approval,
        "decide_approval-approval_id-40-0",
        "decide_approval-principal-40-1",
        "decide_approval-decision-40-2"
    );
    check!(
        po::PolicyService,
        effective_project_limits,
        "effective_project_limits-project_id-41-0"
    );
    check!(
        up::UpdateService,
        select_version,
        "select_version-runtime_id-42-0"
    );
    check!(ur::TokenSource, snapshot, "snapshot-project_id-43-0");
    check!(ag::AgentService, roster, "roster-project_id-44-0");
    check!(
        ag::AgentService,
        current_leader,
        "current_leader-project_id-45-0"
    );
    check!(
        ag::AgentService,
        admitted_work,
        "admitted_work-project_id-46-0"
    );
    check!(ag::AgentService, bindings, "bindings-project_id-47-0");
    check!(
        ag::AgentService,
        capabilities,
        "capabilities-runtime_id-48-0"
    );
    check!(ag::AgentService, get_agent, "get_agent-agent_id-49-0");
    check!(
        ag::AgentService,
        resolve_agent_id,
        "resolve_agent_id-reference-50-0",
        Some("resolve_agent_id-project_id-50-1")
    );
    check!(
        ag::AgentService,
        list_agent_rows,
        "list_agent_rows-project_id-51-0",
        Some("list_agent_rows-status-51-1"),
        Some("list_agent_rows-role-51-2"),
        true
    );
    check!(
        ag::AgentService,
        get_agent_refs,
        "get_agent_refs-agent_id-52-0"
    );
    check!(
        ag::AgentService,
        inspect_agent,
        "inspect_agent-agent_id-53-0",
        155_u32
    );
    check!(
        ag::AgentService,
        leader_status,
        "leader_status-project_id-54-0"
    );
    check!(
        ag::AgentService,
        transfer_leadership,
        "transfer_leadership-project_id-55-0",
        "transfer_leadership-actor-55-1",
        "transfer_leadership-target_agent_id-55-2",
        159_u64
    );
    check!(
        ag::AgentService,
        insights_for,
        "insights_for-project_id-56-0",
        "insights_for-actor-56-1",
        Some("insights_for-since-56-2"),
        &["insights_for-group_by-56-3".to_string()],
        161_u64
    );
    check!(
        ag::AgentService,
        wait_run,
        "wait_run-run_id-57-0",
        std::time::Duration::from_millis(159)
    );
    check!(
        ag::AgentService,
        agent_runs,
        Some("agent_runs-agent-58-0"),
        Some("agent_runs-project_id-58-1"),
        Some("agent_runs-finalize-58-2"),
        Some("agent_runs-actor-58-3"),
        true,
        Some("agent_runs-reason-58-5")
    );
    check!(
        ag::AgentService,
        request_status,
        "request_status-project_id-59-0",
        "request_status-request_message_id-59-1"
    );
    check!(
        ag::AgentService,
        runner_status,
        "runner_status-project_id-60-0",
        "runner_status-actor-60-1"
    );
    check!(
        ag::AgentService,
        active_worktree_count,
        "active_worktree_count-project_id-61-0"
    );
    check!(
        it::IntakeService,
        intake_decision,
        "intake_decision-candidate_id-65-0"
    );
    check!(
        it::IntakeService,
        server_catalog,
        "server_catalog-project_id-66-0"
    );
    check!(
        it::IntakeService,
        issue_agent_token,
        "issue_agent_token-project_id-67-0",
        "issue_agent_token-agent_id-67-1",
        170_u64
    );
    check!(
        mt::MaintenanceService,
        diagnostics,
        "diagnostics-project_id-68-0"
    );
    check!(
        mt::MaintenanceService,
        schedule_maintenance,
        "schedule_maintenance-project_id-69-0"
    );
    check!(
        mt::MaintenanceService,
        read_setup_sandbox,
        Some(std::path::Path::new("read_setup_sandbox-data_dir-70-0")),
        std::path::Path::new("read_setup_sandbox-cwd-70-1"),
        Some("read_setup_sandbox-explicit-70-2")
    );
    check!(
        mt::MaintenanceService,
        retention_sweep,
        "retention_sweep-project_id-71-0"
    );
    check!(me::MessageService, tasks, "tasks-project_id-72-0");
    check!(
        me::MessageService,
        queued_tasks,
        "queued_tasks-project_id-73-0"
    );
    check!(
        me::MessageService,
        eligibility,
        "eligibility-project_id-74-0",
        &["eligibility-evaluated_bindings-74-1".to_string()],
        "eligibility-evaluation_id-74-2"
    );
    check!(me::MessageService, settle, "settle-task_id-75-0");
    check!(me::MessageService, get_task, "get_task-task_id-76-0");
    check!(
        me::MessageService,
        create_task,
        "create_task-project_id-77-0",
        "create_task-actor-77-1",
        "create_task-description-77-2",
        &["create_task-acceptance_criteria-77-3".to_string()],
        &["create_task-dependencies-77-4".to_string()],
        Some("create_task-assignee_agent_id-77-5")
    );
    check!(
        me::MessageService,
        delegate_task,
        "delegate_task-task_id-78-0",
        "delegate_task-actor-78-1",
        "delegate_task-agent_id-78-2"
    );
    check!(
        me::MessageService,
        cancel_task,
        "cancel_task-task_id-79-0",
        "cancel_task-actor-79-1"
    );
    check!(me::MessageService, list_tasks, "list_tasks-project_id-80-0");
    check!(
        me::MessageService,
        inbox,
        "inbox-agent_id-81-0",
        183_u64,
        184_u32
    );
    check!(
        me::MessageService,
        queue,
        "queue-agent_id-82-0",
        "queue-actor-82-1",
        185_u64,
        186_u32
    );
    check!(
        me::MessageService,
        withdraw_message,
        "withdraw_message-message_id-83-0",
        "withdraw_message-actor-83-1",
        "withdraw_message-reason-83-2"
    );
    check!(rv::ReviewService, assign, "assign-target_ref-87-0");
    check!(rv::ReviewService, evidence, "evidence-review_id-88-0");
    check!(rv::ReviewService, packet, "packet-review_id-89-0");
    check!(rv::ReviewService, verdict, "verdict-review_id-90-0");
    check!(
        rv::ReviewService,
        assign_review,
        "assign_review-task_id-91-0",
        "assign_review-actor-91-1",
        "assign_review-reviewer_agent_id-91-2",
        Some("assign_review-focus-91-3"),
        true,
        Some("assign_review-audit_of-91-5")
    );
    check!(
        rv::ReviewService,
        record_review,
        "record_review-task_id-92-0",
        "record_review-actor-92-1",
        "record_review-reviewer_agent_id-92-2",
        "record_review-verdict-92-3",
        Some("record_review-summary-92-4"),
        Some("record_review-request_message_id-92-5")
    );
    check!(
        rv::ReviewService,
        run_task_checks,
        "run_task_checks-task_id-93-0",
        Some(195_u64),
        std::path::Path::new("run_task_checks-log_dir-93-2"),
        &["run_task_checks-check_names-93-3".to_string()],
        std::path::Path::new("run_task_checks-worktree_path-93-4")
    );
    check!(
        rv::ReviewService,
        cross_vendor,
        "cross_vendor-task_id-93-5",
        "cross_vendor-reviewer_agent_id-93-6"
    );
    check!(
        rv::ReviewService,
        returned_patch,
        "returned_patch-task_id-94-0",
        "returned_patch-actor-94-1",
        "returned_patch-artifact_ref-94-2"
    );
    check!(
        rv::ReviewService,
        returned_patch_for_submission,
        "returned_patch_for_submission-task_id-95-0",
        "returned_patch_for_submission-actor-95-1"
    );
    check!(
        se::SessionService,
        assemble_prompt,
        "assemble_prompt-session_id-96-0"
    );
    check!(
        se::SessionService,
        latest_event,
        "latest_event-project_id-97-0"
    );
    check!(
        se::SessionService,
        run_durations,
        "run_durations-project_id-98-0",
        &["run_durations-run_ids-98-1".to_string()]
    );
    check!(se::SessionService, run_status, "run_status-run_id-99-0");
    check!(
        se::SessionService,
        wait_run,
        "wait_run-run_id-100-0",
        std::time::Duration::from_millis(202)
    );
    check!(
        se::SessionService,
        agent_runs,
        Some("agent_runs-agent-101-0"),
        Some("agent_runs-project_id-101-1"),
        Some("agent_runs-finalize-101-2"),
        Some("agent_runs-actor-101-3"),
        true,
        Some("agent_runs-reason-101-5")
    );
    check!(
        se::SessionService,
        request_status,
        "request_status-project_id-102-0",
        "request_status-request_message_id-102-1"
    );
    check!(
        se::SessionService,
        stop_session,
        "stop_session-agent-103-0",
        "stop_session-actor-103-1",
        Some("stop_session-project-103-2"),
        Some(std::time::Duration::from_millis(207)),
        true
    );
    check!(
        se::SessionService,
        runner_status,
        "runner_status-project_id-104-0",
        "runner_status-actor-104-1"
    );
    check!(
        mc::TierSource,
        tiers,
        "tiers-project_id-105-0",
        "tiers-actor-105-1"
    );
    assert!(checks == 99, "all scalar forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per method"
    );
    check!(
        pr::ProjectService,
        open_project,
        "open_project-name-extra-0-0",
        Some("open_project-repo-extra-0-1"),
        Some(JsonValue::String(
            "open_project-policy-extra-0-2".to_string()
        )),
        "open_project-actor-extra-0-3"
    );
    check!(lc::LifecycleService, acquire_claim, &acquire());
    check!(me::MessageRecovery, flush_journal, &flush());
    check!(me::MessageRecovery, reconcile_work, &reconcile());
    check!(rc::RecoveryService, flush, &flush());
    check!(rc::RecoveryService, reconcile, &reconcile());
    check!(iso::LaunchAuthorization, authorize, &policy());
    check!(
        sk::EncodingService,
        encode,
        &"encode-input-extra-8-0".to_string(),
        &sk::ModelRecipe {
            model_id: "encode-recipe-extra-8-1".to_string(),
            dimensions: 768
        },
        &context()
    );
    check!(bc::BatchCheckSource, evaluate, &batch().0, &batch().1);
    check!(
        mc::ChoiceSource,
        admitted_choices,
        "admitted_choices-project_id-extra-10-0",
        &mc::ChoiceSelector::Task("admitted_choices-selector-extra-10-1".to_string()),
        "admitted_choices-actor-extra-10-2"
    );
    check!(
        it::EffectAuthorization,
        authorize_effect,
        "authorize_effect-principal-extra-11-0",
        "authorize_effect-operation-extra-11-1",
        &it::EffectScope {
            project_id: Some("authorize_effect-scope-extra-11-2".to_string()),
            task_id: None,
            workspace_root: None,
            workspace_identity: None,
            resource: None,
            runtime_id: None,
            plugin_id: None,
            run_id: None
        }
    );
    check!(
        it::IntakeService,
        decide,
        it::IntakeKind::McpServer,
        "decide-id-extra-12-1",
        "decide-principal-extra-12-2",
        it::IntakeState::Approved,
        Some("decide-rationale-extra-12-4")
    );
    check!(
        it::IntakeService,
        revoke,
        it::IntakeKind::McpServer,
        "revoke-id-extra-13-1",
        "revoke-principal-extra-13-2",
        Some("revoke-rationale-extra-13-3")
    );
    check!(
        it::IntakeService,
        replay,
        it::IntakeKind::McpServer,
        "replay-project_id-extra-14-1",
        "replay-actor-extra-14-2"
    );
    check!(
        it::IntakeService,
        list,
        it::IntakeKind::McpServer,
        "list-project_id-extra-15-1"
    );
    check!(
        me::MessageService,
        report_task,
        "report_task-task_id-extra-16-0",
        "report_task-actor-extra-16-1",
        &[JsonValue::String(
            "report_task-artifacts-extra-16-2".to_string()
        )],
        &[JsonValue::String(
            "report_task-checks-extra-16-3".to_string()
        )],
        Some("report_task-summary-extra-16-4")
    );
    check!(
        me::MessageService,
        advance_delivery,
        "advance_delivery-message_id-extra-17-0",
        "advance_delivery-actor-extra-17-1",
        wefton_contracts::proto_vocab::DeliveryState::Routed,
        Some("advance_delivery-outcome-extra-17-3")
    );
    check!(
        rv::ReviewService,
        decide_returned_patch,
        "decide_returned_patch-task_id-extra-18-0",
        "decide_returned_patch-actor-extra-18-1",
        "decide_returned_patch-artifact_ref-extra-18-2",
        "decide_returned_patch-diff_sha256-extra-18-3",
        &[JsonValue::String(
            "decide_returned_patch-decisions-extra-18-4".to_string()
        )]
    );
    check!(se::SessionService, reconcile_runs, &reconcile());
    check!(sk::SkillService, approved_versions, &context());
    check!(sk::SkillService, datasets, &context());
    check!(
        sk::SkillService,
        package,
        &context(),
        "package-skill_id-extra-22-1"
    );
    check!(
        mtn::TuningSource,
        view,
        "view-project_id-extra-23-0",
        Some(mtn::TuningRole::Reviewer),
        Some(mc::Tier::High),
        "view-actor-extra-23-3"
    );
    assert!(
        checks == 122,
        "all scalar and selected record methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per additional method"
    );
    let turn = || us::TurnReservationRequest {
        project_id: "turn-project".into(),
        runtime_plugin_id: "turn-runtime".into(),
        agent_id: "turn-agent".into(),
        message_id: "turn-message".into(),
        attempt: 43,
        now: std::time::UNIX_EPOCH + std::time::Duration::from_secs(678),
    };
    check!(
        us::UsageService,
        admit_turn,
        &turn(),
        "admit-actor",
        &wefton_contracts::model_ids::SeatPool::new(
            "record-runtime_plugin_id",
            None,
            Some("admit-model"),
            None
        ),
        true,
        &super::admission_token::token("turn-project", "admit-actor"),
        &super::admission_token::lock("turn-project")
    );
    check!(
        us::UsageService,
        refund_start_failure,
        &turn(),
        "refund-reservation"
    );
    assert!(checks == 124, "all added record forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per added record method"
    );
    let usage_runtimes = ["usage-runtime".to_string()];
    let usage_context = ucr::UsageLaunchContext {
        effective_os_identity: "usage-os".into(),
        launch_context_ref: "usage-context".into(),
        credential_reference: Some("usage-credential".into()),
        access_requirements: vec!["usage-access".into()],
    };
    let usage_expected = format!(
        "usage:{:?}:{:?}",
        &usage_runtimes[..],
        (
            &usage_context.effective_os_identity,
            &usage_context.launch_context_ref,
            &usage_context.credential_reference,
            &usage_context.access_requirements
        )
    );
    assert!(
        error(us::UsageService::collect_for_verification(
            &h,
            &usage_runtimes,
            &usage_context
        )) == sentinel()
    );
    assert!(
        owner.1.lock().expect("record calls").pop().as_deref() == Some(usage_expected.as_str())
    );
    assert!(owner.1.lock().expect("record calls").is_empty());
    checks += 1;
    check!(
        mo::ModelService,
        sync,
        &mo::SyncRequest {
            project_id: "sync-project".into(),
            actor: "sync-actor".into(),
            apply: true,
            dry_run: false,
            now: std::time::UNIX_EPOCH + std::time::Duration::from_secs(791),
            mark_reminded: true,
            verbose: false,
            automatic_trigger: Some("sync-trigger".into()),
            per_runtime_discovery: false
        }
    );
    check!(iso::IsolationService, prepare_mount, &iso::MountPlan);
    check!(
        ag::AgentService,
        wait_agent_lock,
        &ag::AgentLockRequest {
            project_id: "lock-project".into(),
            agent_id: "lock-agent".into(),
            kind: "lock-kind".into(),
            pid: 792,
            heartbeat_ms: 793,
            stale_ms: 794
        },
        std::time::Duration::from_millis(795)
    );
    let wait_request = me::WaitRequest {
        project_id: "wait-project".into(),
        actor_ref: "wait-actor".into(),
        agent: Some("wait-agent".into()),
        for_kinds: "wait-kinds".into(),
        since: Some("wait-since".into()),
        timeout_ms: 796,
        poll_ms: 797,
    };
    let wait_expected = format!(
        "{}::{}:{:?}",
        stringify!(me::MessageService),
        stringify!(wait_for_events),
        (
            &wait_request.project_id,
            &wait_request.actor_ref,
            &wait_request.agent,
            &wait_request.for_kinds,
            &wait_request.since,
            wait_request.timeout_ms,
            wait_request.poll_ms
        )
    );
    assert!(error(me::MessageService::wait_for_events(&h, &wait_request)) == sentinel());
    assert!(owner.1.lock().expect("record calls").pop().as_deref() == Some(wait_expected.as_str()));
    assert!(owner.1.lock().expect("record calls").is_empty());
    checks += 1;
    assert!(checks == 129, "all extended forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per extended method"
    );
    check!(
        se::SessionService,
        session_command,
        &se::SessionCommand {
            kind: "command-kind".into(),
            message_id: Some("command-message".into())
        }
    );
    check!(
        mtn::TuningSource,
        pick,
        &mtn::PickRequest {
            project_id: "pick-project".into(),
            role: mtn::TuningRole::Reviewer,
            task_type: mc::TaskType::Review,
            batch: Some("pick-batch".into()),
            low_risk: true,
            automatic: false,
            scope_runtime: Some("pick-runtime".into()),
            actor: "pick-actor".into()
        }
    );
    check!(
        mtn::TuningSource,
        pin,
        &mtn::PinRequest {
            project_id: "pin-project".into(),
            role: mtn::TuningRole::Reviewer,
            tier: mc::Tier::High,
            cell: None,
            expected_revision: 981,
            actor: "pin-actor".into(),
            scope: Some("pin-scope".into()),
            agent_id: Some("pin-agent".into()),
            task_class: Some("pin-class".into()),
            model: Some("pin-model".into()),
            effort: Some("pin-effort".into()),
            reason: Some("pin-reason".into()),
            expires_at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(982))
        }
    );
    check!(
        mtn::TuningSource,
        cap,
        &mtn::CapRequest {
            project_id: "cap-project".into(),
            kind: None,
            runtime_key: Some("cap-runtime".into()),
            model: Some("cap-model".into()),
            effort: Some("cap-effort".into()),
            remove_cap_id: Some("cap-id".into()),
            expected_revision: 983,
            actor: "cap-actor".into()
        }
    );
    check!(
        sk::SkillService,
        read,
        &sk::ReadRequest {
            principal: "read-principal".into(),
            project_id: "read-project".into(),
            skill_id: "read-skill".into(),
            version_hash: "read-version".into(),
            relative_resource: "read-resource".into(),
            continuation_cursor: Some("read-cursor".into()),
            token_budget: 984,
            deadline: std::time::UNIX_EPOCH + std::time::Duration::from_secs(985),
            cancel_ref: "read-cancel".into()
        }
    );
    assert!(checks == 134, "all additional forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per additional forwarding method"
    );
    check!(
        it::IntakeService,
        open_authorized_service,
        &it::IntakeDecision
    );
    check!(mt::MaintenanceService, cleanup, &mt::CleanupRequest);
    check!(
        sk::SkillService,
        route,
        &sk::RouteRequest {
            project_id: "route-project".into(),
            principal: "route-principal".into(),
            task_text: "route-task".into(),
            top_k: 152,
            language: sk::SkillLanguage::ZhTw,
            deadline: std::time::UNIX_EPOCH + std::time::Duration::from_secs(153),
            candidate_generation: "route-generation".into(),
            trusted_context: Some(sk::TrustedSkillContext {
                actor_role: Some("route-role".into()),
                duty: Some("route-duty".into())
            }),
            cancel_ref: "route-cancel".into()
        }
    );
    assert!(
        checks == 137,
        "all added structured forwarding methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per added structured method"
    );
    (h, checks)
}
