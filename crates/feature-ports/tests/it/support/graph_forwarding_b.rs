use super::support::*;

pub(crate) fn forwarding_scalar_part_b(h: ServiceHandles, owner: &Arc<Owner>, mut checks: usize) {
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
    macro_rules! check_projected {
        ($tr:path, $method:ident, $request:expr, $projection:ident) => {{
            let request = $request;
            let expected = format!(
                "{}::{}:{}",
                stringify!($tr),
                stringify!($method),
                $projection(&request)
            );
            assert!(error(<ServiceHandles as $tr>::$method(&h, &request)) == sentinel());
            assert!(
                owner.1.lock().expect("record calls").pop().as_deref() == Some(expected.as_str())
            );
            assert!(owner.1.lock().expect("record calls").is_empty());
            checks += 1;
        }};
    }
    check_projected!(
        ag::AgentService,
        spawn_agent,
        ag::SpawnRequest {
            project_id: "spawn-project_id".into(),
            role: "spawn-role".into(),
            actor: "spawn-actor".into(),
            runtime: Some("spawn-runtime".into()),
            parent: Some("spawn-parent".into()),
            model: Some("spawn-model".into()),
            effort: Some("spawn-effort".into()),
            worktree: Some("spawn-worktree".into()),
            worktree_of: Some("spawn-worktree_of".into()),
            refs: vec![("spawn-ref".into(), "spawn-alias".into())],
            options: vec!["spawn-option".into()],
            no_create_worktree: true,
            purpose: Some("spawn-purpose".into()),
            name: Some("spawn-name".into()),
            task_class: Some("spawn-task_class".into())
        },
        trace_spawn
    );
    check_projected!(
        ag::AgentService,
        retire_agent,
        ag::RetireRequest {
            agent: Some("retire-agent".into()),
            actor: "retire-actor".into(),
            project_id: Some("retire-project_id".into()),
            keep_refs: true,
            remove_worktree: false,
            remove_state: true,
            force: false,
            all: true,
            keep_state: false
        },
        trace_retire
    );
    check_projected!(
        ag::AgentService,
        say_agent,
        me::SayRequest {
            agent: "say-agent".into(),
            text: "say-text".into(),
            actor: "say-actor".into(),
            project_id: Some("say-project_id".into()),
            from: Some("say-from".into()),
            message_type: None,
            request_id: Some("say-request_id".into()),
            context: None
        },
        trace_say
    );
    check_projected!(
        me::MessageService,
        say_agent,
        me::SayRequest {
            agent: "say-agent".into(),
            text: "say-text".into(),
            actor: "say-actor".into(),
            project_id: Some("say-project_id".into()),
            from: Some("say-from".into()),
            message_type: None,
            request_id: Some("say-request_id".into()),
            context: None
        },
        trace_say
    );
    check_projected!(
        ag::AgentService,
        ask_agent,
        se::AskRequest {
            routing: None,
            agent: "ask-agent".into(),
            text: "ask-text".into(),
            actor: "ask-actor".into(),
            project_id: Some("ask-project_id".into()),
            from: Some("ask-from".into()),
            request_id: Some("ask-request_id".into()),
            task: Some("ask-task".into()),
            task_assign: true,
            task_tier: None,
            write: false,
            model: Some("ask-model".into()),
            effort: Some("ask-effort".into()),
            named_choice: Default::default(),
            timeout_min: Some(873),
            context: None,
            ignore_quota: true,
            kind: Some("ask-kind".into()),
            files: Vec::new(),
        },
        trace_ask
    );
    check_projected!(
        ag::AgentService,
        begin_ask,
        se::AskRequest {
            routing: None,
            agent: "ask-agent".into(),
            text: "ask-text".into(),
            actor: "ask-actor".into(),
            project_id: Some("ask-project_id".into()),
            from: Some("ask-from".into()),
            request_id: Some("ask-request_id".into()),
            task: Some("ask-task".into()),
            task_assign: true,
            task_tier: None,
            write: false,
            model: Some("ask-model".into()),
            effort: Some("ask-effort".into()),
            named_choice: Default::default(),
            timeout_min: Some(873),
            context: None,
            ignore_quota: true,
            kind: Some("ask-kind".into()),
            files: Vec::new(),
        },
        trace_ask
    );
    check_projected!(
        se::SessionService,
        ask_agent,
        se::AskRequest {
            routing: None,
            agent: "ask-agent".into(),
            text: "ask-text".into(),
            actor: "ask-actor".into(),
            project_id: Some("ask-project_id".into()),
            from: Some("ask-from".into()),
            request_id: Some("ask-request_id".into()),
            task: Some("ask-task".into()),
            task_assign: true,
            task_tier: None,
            write: false,
            model: Some("ask-model".into()),
            effort: Some("ask-effort".into()),
            named_choice: Default::default(),
            timeout_min: Some(873),
            context: None,
            ignore_quota: true,
            kind: Some("ask-kind".into()),
            files: Vec::new(),
        },
        trace_ask
    );
    check_projected!(
        se::SessionService,
        begin_ask,
        se::AskRequest {
            routing: None,
            agent: "ask-agent".into(),
            text: "ask-text".into(),
            actor: "ask-actor".into(),
            project_id: Some("ask-project_id".into()),
            from: Some("ask-from".into()),
            request_id: Some("ask-request_id".into()),
            task: Some("ask-task".into()),
            task_assign: true,
            task_tier: None,
            write: false,
            model: Some("ask-model".into()),
            effort: Some("ask-effort".into()),
            named_choice: Default::default(),
            timeout_min: Some(873),
            context: None,
            ignore_quota: true,
            kind: Some("ask-kind".into()),
            files: Vec::new(),
        },
        trace_ask
    );
    check!(
        se::SessionService,
        run_host,
        &se::SessionHostRequest {
            agent: "host-agent".into(),
            project: Some("host-project".into()),
            write: true,
            actor: Some("host-actor".into()),
            model: Some("host-model".into()),
            effort: Some("host-effort".into()),
            poll_ms: Some(10),
            max_hops: Some(11),
            idle_exit_ms: Some(12),
            instructions: Some("host-instructions".into()),
            no_instructions: false,
            once: true,
            fresh: true,
            context: None,
            ignore_quota: true,
            operation_budget_ms: Some(37_000),
            run_id: Some("host-run".into()),
            data_dir: Some("host-data".into())
        }
    );
    assert!(
        checks == 146,
        "all extended request forwarding methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per extended request method"
    );
    fn work() -> ptr::WorkIdentity {
        ptr::WorkIdentity {
            interface_revision: "rev".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "reason".into(),
            project_id: "project".into(),
            agent_id: "agent".into(),
            run_id: "run".into(),
            session_id: "session".into(),
            turn_id: Some("turn".into()),
            attempt_id: "attempt".into(),
            request_message_ids: vec!["message".into()],
            task_ids: vec!["task".into()],
            runtime_id: "runtime".into(),
            mode: "mode".into(),
            context_identity_ref: "context".into(),
            owner_epoch: 2,
            checkpoint_ref: None,
            stop_intent_revision: 4,
            predecessor_attempt_id: None,
        }
    }
    fn tree() -> ptr::ProcessTreeIdentity {
        ptr::ProcessTreeIdentity {
            interface_revision: "rev".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "reason".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 2,
            boot_identity: "boot".into(),
            root_pid: 42,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: ptr::SupervisionMechanism::Job,
            assignment_status: ptr::AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "invocation".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }
    check!(lc::LifecycleService, register_tree, &tree());
    check!(
        lc::LifecycleService,
        release_claim,
        &lc::LifecycleClaimReleaseRequest {
            interface_revision: "release-revision".into(),
            schema_version: 2,
            request_id: "release-request".into(),
            scope: scope(),
            reason_code: "release-reason".into(),
            operation_id: "release-operation".into(),
            requester_identity: "release-requester".into(),
            deadline: deadline(),
            data_dir_identity: "release-data".into(),
            owner_identity: "release-owner".into(),
            owner_epoch: 3,
            fencing_revision: 4,
            resource_identity: "release-resource".into(),
            claim_ref: "release-claim".into()
        }
    );
    check!(
        lc::LifecycleService,
        liveness,
        &ptr::TreeLivenessRequest {
            interface_revision: "live-revision".into(),
            schema_version: 3,
            request_id: "live-request".into(),
            scope: scope(),
            reason_code: "live-reason".into(),
            tree: tree(),
            fresh: true,
            deadline: deadline()
        }
    );
    check!(
        lc::LifecycleService,
        close,
        &ptr::TreeCloseRequest {
            interface_revision: "close-revision".into(),
            schema_version: 4,
            request_id: "close-request".into(),
            scope: scope(),
            reason_code: "close-code".into(),
            tree: tree(),
            mode: ptr::TreeCloseMode::Cancel,
            reason: "close-reason".into(),
            deadline: deadline(),
            cancel_ref: "close-cancel".into()
        }
    );
    check!(se::SessionService, claim_work, &work());
    let lease = || ppr::LeaseRequest {
        interface_revision: "lease-v1".into(),
        schema_version: 1,
        request_id: "lease-ab".into(),
        scope: scope(),
        reason_code: "lease-ac".into(),
        operation: ppr::LeaseOperation::Acquire,
        lease: ppr::InstallationLease {
            interface_revision: "inner-v1".into(),
            schema_version: 1,
            request_id: "inner-ad".into(),
            scope: scope(),
            reason_code: "inner-ae".into(),
            lease_id: "lease-af".into(),
            runtime_id: "runtime-ag".into(),
            install_id: "install-ah".into(),
            version_identity_ref: "version-ai".into(),
            purpose: ppr::LeasePurpose::RunUse,
            owner_identity: "owner-aj".into(),
            owner_epoch: 59,
            fencing_revision: 61,
            expires_at_utc: std::time::UNIX_EPOCH,
            operation_id: "op-ak".into(),
        },
        expected_fencing_revision: 67,
        expected_install_generation: None,
        work_identity_ref: Some("work-al".into()),
        tree_identity_ref: Some("tree-am".into()),
        deadline: deadline(),
    };
    check!(up::UpdateService, lease, &lease());
    assert!(checks == 152, "all lifecycle forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per lifecycle method"
    );
    let notice_key = || uo::UsageNoticeKey::Digest {
        project_id: "notice-project".into(),
        digest_id: "notice-digest".into(),
    };
    let notice = || uo::UsageNoticeCandidate {
        key: notice_key(),
        kind: uo::UsageNoticeKind::Digest,
        body: "notice-body".into(),
        evidence_snapshot: uo::CandidateEvidence {
            evaluation_id: "notice-evaluation".into(),
            observed_at_utc: std::time::UNIX_EPOCH + std::time::Duration::from_secs(400),
            readings: vec![],
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: Some(vec![]),
            evidence_refs: vec!["notice-evidence".into()],
        },
        created_at_utc: std::time::UNIX_EPOCH + std::time::Duration::from_secs(401),
        destination_role: uo::NoticeDestinationRole::CurrentLeader,
        initial_wake_request: true,
        reset_at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(402)),
        latest_presentation_at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(403)),
    };
    check!(us::UsageService, notice_body, &notice());
    check!(
        us::UsageService,
        check,
        &uc::CheckRequest {
            runtime: Some("check-runtime".into()),
            lang: uc::Language::ZhTw,
            step: Some(404),
            if_stale: true,
            sandbox: Some("check-sandbox".into()),
            project: Some("check-project".into()),
            actor: "check-actor".into()
        },
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(405)
    );
    check!(me::MessageService, accept_notice, &notice());
    check!(me::MessageService, receipt, &notice_key());
    check!(
        me::MessageService,
        escalate_wake,
        &uo::WakeEscalationIntent {
            kind: uo::DeliveryControlKind::Wake,
            candidate_key: notice_key(),
            latest_presentation_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(406),
            requested_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(407)
        }
    );
    assert!(
        checks == 157,
        "all notice request forwarding methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per notice request method"
    );
    fn claim() -> ptr::LifecycleClaim {
        ptr::LifecycleClaim {
            interface_revision: "rev".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "reason".into(),
            data_dir_identity: "root".into(),
            owner_identity: "owner".into(),
            owner_epoch: 2,
            fencing_revision: 3,
            resource_identity: "resource".into(),
            claim_ref: "claim".into(),
        }
    }
    check!(
        st::SetupService,
        plan,
        &st::RegistrationPlanRequest {
            interface_revision: "plan-interface_revision".into(),
            schema_version: 201,
            request_id: "plan-request_id".into(),
            scope: scope(),
            reason_code: "plan-reason_code".into(),
            operation_id: "plan-operation_id".into(),
            requester_identity: "plan-requester_identity".into(),
            deadline: deadline(),
            registration_id: "plan-registration_id".into(),
            install_record_id: "plan-install_record_id".into(),
            kind: prr::RegistrationKind::UserUnit,
            os_object_identity: "plan-os_object_identity".into(),
            owner_user_or_service_account: "plan-owner_user_or_service_account".into(),
            executable_identity: "plan-executable_identity".into(),
            argv_template_ref: "plan-argv_template_ref".into(),
            working_directory_identity: "plan-working_directory_identity".into(),
            active_install_pointer_ref: "plan-active_install_pointer_ref".into(),
            restart_policy_ref: "plan-restart_policy_ref".into(),
            relaunch_attempt_ledger_ref: "plan-relaunch_attempt_ledger_ref".into(),
            relaunch_accounting: prr::RelaunchAccounting::Ledger,
            desired_enabled: true,
            confirmed_choice_revision: 221,
            privilege_requirement: "plan-privilege_requirement".into(),
            setup_resume: true
        }
    );
    check!(
        st::SetupService,
        apply,
        &st::RegistrationApplyRequest {
            interface_revision: "apply-interface_revision".into(),
            schema_version: 211,
            request_id: "apply-request_id".into(),
            scope: scope(),
            reason_code: "apply-reason_code".into(),
            operation_id: "apply-operation_id".into(),
            requester_identity: "apply-requester_identity".into(),
            deadline: deadline(),
            registration_id: "apply-registration_id".into(),
            install_record_id: "apply-install_record_id".into(),
            expected_record_revision: 220,
            kind: prr::RegistrationKind::UserUnit,
            os_object_identity: "apply-os_object_identity".into(),
            owner_user_or_service_account: "apply-owner_user_or_service_account".into(),
            created_by_wefton: true,
            executable_identity: "apply-executable_identity".into(),
            argv_template_ref: "apply-argv_template_ref".into(),
            working_directory_identity: "apply-working_directory_identity".into(),
            active_install_pointer_ref: "apply-active_install_pointer_ref".into(),
            restart_policy_ref: "apply-restart_policy_ref".into(),
            relaunch_attempt_ledger_ref: "apply-relaunch_attempt_ledger_ref".into(),
            relaunch_accounting: prr::RelaunchAccounting::Ledger,
            desired_enabled: true,
            confirmed_choice_revision: 233,
            content_identity: "apply-content_identity".into(),
            setup_resume: true,
            privilege_requirement: "apply-privilege_requirement".into()
        },
        &claim()
    );
    check!(
        st::SetupService,
        disable,
        &st::RegistrationDisableRequest {
            interface_revision: "disable-interface_revision".into(),
            schema_version: 221,
            request_id: "disable-request_id".into(),
            scope: scope(),
            reason_code: "disable-reason_code".into(),
            operation_id: "disable-operation_id".into(),
            requester_identity: "disable-requester_identity".into(),
            deadline: deadline(),
            registration_id: "disable-registration_id".into(),
            install_record_id: "disable-install_record_id".into(),
            expected_record_revision: 230,
            kind: prr::RegistrationKind::UserUnit,
            os_object_identity: "disable-os_object_identity".into(),
            owner_user_or_service_account: "disable-owner_user_or_service_account".into(),
            executable_identity: "disable-executable_identity".into(),
            active_install_pointer_ref: "disable-active_install_pointer_ref".into(),
            desired_enabled: true,
            confirmed_choice_revision: 237,
            content_identity: "disable-content_identity".into(),
            setup_resume: true,
            privilege_requirement: "disable-privilege_requirement".into()
        },
        &claim()
    );
    check!(
        st::SetupService,
        remove,
        &st::RegistrationRemoveRequest {
            interface_revision: "remove-interface_revision".into(),
            schema_version: 231,
            request_id: "remove-request_id".into(),
            scope: scope(),
            reason_code: "remove-reason_code".into(),
            operation_id: "remove-operation_id".into(),
            requester_identity: "remove-requester_identity".into(),
            deadline: deadline(),
            registration_id: "remove-registration_id".into(),
            install_record_id: "remove-install_record_id".into(),
            expected_record_revision: 240,
            kind: prr::RegistrationKind::UserUnit,
            os_object_identity: "remove-os_object_identity".into(),
            owner_user_or_service_account: "remove-owner_user_or_service_account".into(),
            executable_identity: "remove-executable_identity".into(),
            active_install_pointer_ref: "remove-active_install_pointer_ref".into(),
            desired_enabled: true,
            confirmed_choice_revision: 247,
            content_identity: "remove-content_identity".into(),
            setup_resume: true,
            privilege_requirement: "remove-privilege_requirement".into(),
            relaunch_attempt_ledger_ref: "remove-relaunch_attempt_ledger_ref".into()
        },
        &claim()
    );
    assert!(checks == 161, "all setup forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per setup method"
    );
    let version = || ppr::LaunchVersionIdentity {
        interface_revision: "version-revision".into(),
        schema_version: 12,
        request_id: "version-request".into(),
        scope: scope(),
        reason_code: "version-reason".into(),
        runtime_id: "version-runtime".into(),
        mode: "version-mode".into(),
        install_id: "version-install".into(),
        selected_version: "version-selected".into(),
        artifact_identity: "version-artifact".into(),
        canonical_executable_identity: "version-executable".into(),
        asset_identities: vec!["version-asset".into()],
        verification_record_ref: "version-verification".into(),
        capability_record_ref: "version-capability".into(),
        active_generation: 13,
        known_good_ref: Some("version-good".into()),
        provenance_ref: "version-provenance".into(),
        integrity_evidence: ppr::IntegrityEvidence::NotPublished,
    };
    check!(up::UpdateService, stage, &version());
    check!(
        iso::LaunchAuthorization,
        authorize_recovery,
        &ppr::RecoveryPolicyRequest {
            interface_revision: "recovery-revision".into(),
            schema_version: 14,
            request_id: "recovery-request".into(),
            scope: scope(),
            reason_code: "recovery-reason".into(),
            policy: policy(),
            saved_policy_revision: 15,
            saved_authorization_revision: 16,
            checkpoint_ref: "recovery-checkpoint".into(),
            deadline: deadline()
        }
    );
    check!(
        iso::IsolationService,
        authorize_launch,
        &pf::BackendSpawnRequest {
            interface_revision: "spawn-revision".into(),
            schema_version: 17,
            request_id: "spawn-request".into(),
            scope: scope(),
            reason_code: "spawn-reason".into(),
            work: work(),
            parent_tree: Some(tree()),
            version: version(),
            lease: lease().lease,
            policy: policy(),
            profile_ref: "spawn-profile".into(),
            runtime_id: "spawn-runtime".into(),
            mode: "spawn-mode".into(),
            argv_template_ref: "spawn-argv".into(),
            transient_input_ref: "spawn-input".into(),
            deadline: deadline(),
            cancel_ref: "spawn-cancel".into(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        }
    );
    assert!(
        checks == 164,
        "all launch policy forwarding methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per launch policy method"
    );
    check!(
        it::IntakeService,
        propose,
        "proposal-project",
        "proposal-actor",
        &it::IntakeProposal::Skill(it::SkillIntakeProposal {
            name: "proposal-name".into(),
            purpose: "proposal-purpose".into(),
            description: Some("proposal-description".into()),
            source: Some("proposal-source".into())
        })
    );
    let turn_deadline = tc::TurnDeadline {
        expires_at: std::time::Instant::now(),
        cleanup_budget: std::time::Duration::from_millis(631),
    };
    check_projected!(
        se::SessionService,
        cancel_turn,
        tc::CancellationRequest {
            caller: Some("human:operator".into()),
            turn_id: "cancel-turn".into(),
            revision: 632,
            reason: tc::CancellationReason {
                reason: "cancel-reason".into()
            },
            deadline: turn_deadline.clone()
        },
        trace_cancel
    );
    check_projected!(
        se::SessionService,
        close_session,
        tc::CloseRequest {
            runtime_session_id: "close-session".into(),
            mode: ptr::TreeCloseMode::Drain,
            deadline: turn_deadline.clone()
        },
        trace_close
    );
    let sandbox = pr::SandboxSetRequest {
        actor: "sandbox-actor".into(),
        project_id: "sandbox-project".into(),
        sandbox: Some(JsonValue::String("sandbox-policy".into())),
        replace_gpu_windows: true,
        requested_by: Some("sandbox-requester".into()),
        requested_action: "sandbox-action".into(),
    };
    let mut mutate =
        |_: Option<&JsonValue>, _: &pr::ProjectRecord| -> R<Option<JsonValue>> { Err(sentinel()) };
    let mutate_ref: &mut pr::SandboxMutation = &mut mutate;
    let sandbox_expected = format!(
        "sandbox:{:?}:{:?}",
        sandbox,
        Some(format!("{:p}", std::ptr::from_ref(&*mutate_ref)))
    );
    assert!(
        error(pr::ProjectService::set_sandbox(
            &h,
            &sandbox,
            Some(mutate_ref)
        )) == sentinel()
    );
    assert!(
        owner.1.lock().expect("record calls").pop().as_deref() == Some(sandbox_expected.as_str())
    );
    assert!(owner.1.lock().expect("record calls").is_empty());
    checks += 1;
    let turn = tc::TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "turn-message".into(),
        turn_id: "turn-id".into(),
        runtime_session_id: "turn-session".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "turn-text".into(),
        prompt_member_ids: vec!["turn-member".into()],
        timeouts: tc::TurnTimeouts {
            idle_ms: 633,
            tool_ms: 634,
            total_ms: 635,
            first_event_ms: 636,
        },
        deadline: turn_deadline,
        cancellation_ref: "turn-cancel".into(),
    };
    let mut callback = |_: tc::TurnEvent| {};
    let callback_ref: &mut dyn FnMut(tc::TurnEvent) = &mut callback;
    let turn_expected = format!(
        "turn:{}:{:p}",
        trace_turn(&turn),
        std::ptr::from_ref(&*callback_ref)
    );
    assert!(error(se::SessionService::start_turn(&h, &turn, callback_ref)) == sentinel());
    assert!(owner.1.lock().expect("record calls").pop().as_deref() == Some(turn_expected.as_str()));
    assert!(owner.1.lock().expect("record calls").is_empty());
    checks += 1;
    assert!(
        checks == 169,
        "all turn and sandbox forwarding methods covered"
    );
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per turn and sandbox method"
    );
    fn routing_fixture() -> mc::RoutingSnapshotV1 {
        use wefton_feature_ports::model_choice::*;
        RoutingSnapshotV1 {
            version: 1,
            routing_auto: true,
            automatic: Some(AutomaticScope {
                project_id: "project-a".into(),
                agent_id: "agent-a".into(),
                runtime_key: "runtime-a".into(),
            }),
            origin: ChoiceOrigin::Explicit,
            retained: EffectiveChoice {
                task_type: None,
                tier: Some(Tier::Mid),
                runtime_key: "runtime-a".into(),
                model: Some("model-a".into()),
                cli_id: None,
                catalog_identity_reason: None,
                effort: None,
            },
            human_dimensions: vec![],
            task_map: TaskTierMap {
                version: 1,
                entries: TaskTierMapEntries {
                    design_draft: Tier::Top,
                    review: Tier::Top,
                    implementation: Tier::Working,
                    test_run: Tier::Working,
                    code_fix: Tier::Working,
                    build: Tier::Working,
                    mechanical_edit: Tier::Working,
                },
                provenance: None,
            },
            task_class: Some("B".into()),
            role: Some(RoutingRole::Author),
            audit_of: None,
            authors: vec![],
            effective_author: None,
            review_kind: RoutingReviewKind::Unit,
            verified_companion: None,
            class_map: BTreeMap::from([
                ("A".into(), (Tier::High, Tier::Top)),
                ("B".into(), (Tier::Mid, Tier::High)),
                ("C".into(), (Tier::Low, Tier::Mid)),
                ("D".into(), (Tier::Low, Tier::Mid)),
            ]),
            settings_revision: 1,
            decision_revision: Some(1),
            retained_request_ref: None,
            allowed_models: vec![],
            denied_models: vec![],
            restrictions_valid: true,
            allow_api_key_models: false,
            pins: vec![],
            tuning_pin_event_id: None,
            candidates: vec![],
            gate_expectations: vec![],
        }
    }
    check_projected!(
        me::MessageService,
        send,
        pe::EnvelopeInput {
            project_id: "envelope-project".into(),
            from: "envelope-from".into(),
            to: "envelope-to".into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Question,
            body: BTreeMap::from([(
                "envelope-key".into(),
                JsonValue::String("envelope-value".into())
            )]),
            idempotency_key: "envelope-idempotency".into(),
            task_id: Some("envelope-task".into()),
            thread_id: Some("envelope-thread".into()),
            correlation_id: Some("envelope-correlation".into()),
            priority: None,
            response_required: Some(true),
            message_id: Some("envelope-message".into()),
            context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh)
        },
        trace_envelope
    );
    let choice = mc::ChoiceRequest {
        project_id: "choice-project".into(),
        actor: "choice-actor".into(),
        task_id: Some("choice-task".into()),
        agent_id: "choice-agent".into(),
        requested: mc::RequestedChoice {
            task_type: Some(mc::TaskType::Review),
            tier: Some(mc::Tier::High),
            runtime_key: Some("choice-runtime".into()),
            model: Some("choice-model".into()),
            effort: Some("choice-effort".into()),
            require_tier: true,
            task_class: Some("choice-class".into()),
        },
        tier_reason: Some("choice-tier-reason".into()),
        classification_reason: Some("choice-classification".into()),
        evaluation_id: "choice-evaluation".into(),
        proposed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(701),
        routing_context: ok(mc::validate_routing_snapshot(routing_fixture())),
    };
    let capabilities = [ucr::RuntimeCapabilityRecord {
        runtime_id: "cap-runtime".into(),
        runtime_version: "cap-version".into(),
        modes: vec![],
        probed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(702),
        evidence_refs: vec!["cap-evidence".into()],
    }];
    let gates = [mc::Gate {
        gate: mc::GateKind::Authority,
        owner: "gate-owner".into(),
        revision: 703,
        outcome: mc::GateOutcome::Held,
        project_id: "gate-project".into(),
        actor: "gate-actor".into(),
        runtime_key: "gate-runtime".into(),
        canonical_model_id: Some("gate-model".into()),
        binding_id: "gate-binding".into(),
        task_id: Some("gate-task".into()),
        request_scope: "gate-scope".into(),
        record_id: "gate-record".into(),
        evaluation_id: "gate-evaluation".into(),
        observed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(704),
        valid_until: std::time::UNIX_EPOCH + std::time::Duration::from_secs(705),
        reason: "gate-reason".into(),
        reset_at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(706)),
    }];
    let choice_override = mc::TaskModelOverride {
        id: "override-id".into(),
        revision: 707,
        policy_revision: 708,
        project_id: "override-project".into(),
        task_id: "override-task".into(),
        mode: mc::OverrideMode::Tier,
        tier: Some(mc::Tier::Mid),
        runtime_key: Some("override-runtime".into()),
        model: Some("override-model".into()),
        effort: Some("override-effort".into()),
        actor: "override-actor".into(),
        changed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(709),
        event_id: "override-event".into(),
    };
    check!(
        mc::ChoiceSource,
        select,
        &choice,
        &tier_value(),
        &capabilities[..],
        &gates[..],
        Some(&choice_override)
    );
    assert!(checks == 171, "all direct forwarding methods covered");
    assert!(
        owner.0.load(Ordering::SeqCst) == checks,
        "one call per direct forwarding method"
    );
}
