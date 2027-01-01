// Reading a plan's use through the real admission entry, with a stand-in for
// the usage command and a clock the test moves.

#[derive(Clone, Copy, PartialEq)]
enum Says {
    Good(f64),
    ExitsNonZero,
    Unreadable,
    TooSlow,
    ProbeBusy,
    Answers(&'static str),
}

struct Command {
    says: Mutex<Says>,
    clock: Arc<TestClock>,
    // When each run happened, and whether it ran on the thread of the turn.
    runs: Mutex<Vec<(std::time::SystemTime, bool)>>,
    turn_thread: std::thread::ThreadId,
    // Run once at the start of the next launch: what another question does
    // between this question's ticket and its answer.
    on_launch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl wefton_isolation::usage_source::UsageSourcePort for Command {
    fn launch(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &wefton_isolation::usage_source::UsageSourceCommand<'_>,
        _: Option<&str>,
        _: Duration,
    ) -> Result<String, WeftonError> {
        let between = self.on_launch.lock().unwrap().take();
        if let Some(between) = between {
            between();
        }
        let now = *self.clock.0.lock().unwrap();
        let beside = std::thread::current().id() != self.turn_thread;
        self.runs.lock().unwrap().push((now, !beside));
        let failed = |reason: &str| {
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "stand-in".into(),
                details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
            })
        };
        let reset = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 + 3 * 86_400_000;
        match *self.says.lock().unwrap() {
            Says::Good(used) => Ok(format!(
                r#"{{"allowance":{{"window":{{"usedPercent":{used},"resetsAtMs":{reset}}},"weekly":{{"usedPercent":{used},"resetsAtMs":{reset}}}}}}}"#
            )),
            Says::ExitsNonZero => failed("usage_source_nonzero_exit"),
            Says::TooSlow => failed("usage_source_timed_out"),
            Says::ProbeBusy => Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "stand-in".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("usage_probe_running".into()),
                )]),
            }),
            Says::Answers(text) => Ok(text.into()),
            Says::Unreadable => Ok("the weather is fine".into()),
        }
    }
}

struct TestClock(Mutex<std::time::SystemTime>);

impl wefton_execution_ports::clock::ClockPort for TestClock {
    fn now(&self) -> std::time::SystemTime {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable("unused"))
    }
}

struct FailingLaunch;
#[rustfmt::skip]
impl wefton_feature_ports::isolation::IsolationService for FailingLaunch {
    fn authorize_launch(&self, _: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> { Err(unavailable("unused")) }
    fn prepare_mount(&self, _: &wefton_feature_ports::isolation::MountPlan) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError> { Err(unavailable("unused")) }
    fn credential_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> { Err(unavailable("unused")) }
    fn egress_plan(&self, _: &str) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError> { Err(unavailable("unused")) }
    fn launch_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "launch_context not available in this build".into(),
            details: Default::default(),
        })
    }
}

fn turn_token(message: &str, runtime: &str) -> wefton_feature_ports::usage::AdmissionToken {
    wefton_feature_ports::usage::__mint_from_session_grant(
        "p",
        "agent:a",
        &wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "v1".into(),
            schema_version: 1,
            request_id: message.into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: Some("p".into()),
            },
            reason_code: "work".into(),
            project_id: "p".into(),
            agent_id: "a1".into(),
            run_id: "run".into(),
            session_id: "s".into(),
            turn_id: Some(message.into()),
            attempt_id: message.into(),
            request_message_ids: vec![message.into()],
            task_ids: vec![],
            runtime_id: runtime.into(),
            mode: "agent".into(),
            context_identity_ref: "ctx".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
    )
}

fn muse_binding(runtime: &str) -> wefton_contracts::usage_records::UsageBinding {
    wefton_contracts::usage_records::UsageBinding {
        project_id: "p".into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

struct Day {
    query: Arc<crate::read_query::ReadQuery>,
    runtime: &'static str,
    state: Arc<State>,
    pacing: crate::pacing_compose::PacingCompose,
    command: Arc<Command>,
    store: Arc<Store>,
    policy: Arc<Mutex<JsonValue>>,
    asked: std::cell::Cell<u32>,
    // The services stay open while the graph lives.
    _graph: Box<dyn std::any::Any>,
}

// 2026-12-24 08:00 at +08:00.
const MORNING: u64 = 1_798_070_400;

impl Day {
    fn new(says: Says) -> Day {
        Day::of("meta.muse", says)
    }

    fn of(runtime: &'static str, says: Says) -> Day {
        Day::ask(runtime, says, None)
    }

    /// A day whose usage source the authorization refuses with `cause`.
    fn ask(runtime: &'static str, says: Says, refuse: Option<&'static str>) -> Day {
        Day::ask_full(runtime, says, refuse, false)
    }

    /// A day whose launch context fails too when `launch_down`: reads fail
    /// before the program is started.
    fn ask_full(
        runtime: &'static str,
        says: Says,
        refuse: Option<&'static str>,
        launch_down: bool,
    ) -> Day {
        use wefton_feature_ports::compose::{
            BoundService, ServiceSlot, bind_service, open_service_graph, service_graph,
            service_handles,
        };
        let binding = muse_binding(runtime);
        // A second account of the same program, for what must not cross over.
        let mut second = muse_binding(runtime);
        second.opaque_source_binding = "source-2".into();
        second.agent_id = Some("a2".into());
        let mut accounts = vec![binding.clone()];
        if runtime == "xai.grok" {
            accounts.push(second);
        }
        let agents = || budget_fakes::agents(accounts.clone(), None);
        let (mut ledger, _, _, _) = budget_fakes::fixture(agents());
        let store = Arc::new(Store::default());
        let state = Arc::new(State {
            base: ledger._state.clone(),
            store: store.clone(),
            audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))),
        });
        ledger._state = state.clone();
        let mut graph = service_graph(2).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let other = ports::graph_fixtures::owner();
        for (slot, service) in ports::graph_fixtures::bindings(&other) {
            if slot != ServiceSlot::Projects && slot != ServiceSlot::Agents {
                bind_service(&handles, service).unwrap();
            }
        }
        let policy = Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new())));
        bind_service(
            &handles,
            BoundService::Projects(Arc::new(Policy(policy.clone()))),
        )
        .unwrap();
        bind_service(&handles, BoundService::Agents(Arc::new(agents()))).unwrap();
        open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
        let clock = Arc::new(TestClock(Mutex::new(
            UNIX_EPOCH + Duration::from_secs(MORNING),
        )));
        let command = Arc::new(Command {
            says: Mutex::new(says),
            clock: clock.clone(),
            runs: Mutex::default(),
            turn_thread: std::thread::current().id(),
            on_launch: Mutex::default(),
        });
        let reads = Arc::new(crate::read_state::read_state(state.clone()));
        let health = Arc::new(crate::health::health_episodes(
            state.clone(),
            handles.clone(),
        ));
        let isolation: Arc<dyn wefton_feature_ports::isolation::IsolationService> =
            if launch_down {
                Arc::new(FailingLaunch)
            } else {
                Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0)))
            };
        let mut query = crate::read_query::read_query(
            isolation,
            Arc::new(ports::RecordingExecution::default()),
            reads.clone(),
            health,
        )
        .with_test_source(command.clone());
        query.authorize = Some(Arc::new(move |_| refuse.map(str::to_string)));
        let query = Arc::new(query);
        let report = Arc::new(crate::report_service::report_service(
            state.clone(),
            handles.clone(),
            handles.clone(),
            handles.clone(),
            Arc::new(crate::accounting::receipt_store(state.clone())),
            Arc::new(ledger),
            query.clone(),
        ));
        let mut pacing = crate::pacing_compose::pacing_compose(
            state.clone(),
            handles.clone(),
            handles.clone(),
            handles,
            reads.clone(),
            reads,
            report,
        );
        crate::pacing_compose::test_audit_owner(
            &mut pacing,
            clock,
            std::env::current_dir()
                .unwrap()
                .join("virtual/admission-audit.lock"),
        );
        Day {
            query,
            runtime,
            state,
            pacing,
            command,
            store,
            policy,
            asked: std::cell::Cell::new(0),
            _graph: Box::new(graph),
        }
    }

    fn at(&self, minutes: u64) -> std::time::SystemTime {
        let now = UNIX_EPOCH + Duration::from_secs(MORNING + minutes * 60);
        *self.command.clock.0.lock().unwrap() = now;
        now
    }

    fn says(&self, says: Says) {
        *self.command.says.lock().unwrap() = says;
    }

    /// One turn, as the session host asks for it; the background read it may
    /// start is let finish afterwards.
    fn turn(&self, minutes: u64) -> wefton_feature_ports::usage::PreTurnAdmission {
        self.turn_waiting(minutes, None)
    }

    fn turn_waiting(
        &self,
        minutes: u64,
        timeout_ms: Option<u64>,
    ) -> wefton_feature_ports::usage::PreTurnAdmission {
        self.turn_waiting_as(minutes, timeout_ms, None)
    }

    fn turn_waiting_as(
        &self,
        minutes: u64,
        timeout_ms: Option<u64>,
        account: Option<&str>,
    ) -> wefton_feature_ports::usage::PreTurnAdmission {
        use wefton_feature_ports::usage::UsageService;
        let now = self.at(minutes);
        let number = self.asked.get() + 1;
        self.asked.set(number);
        let turn = wefton_contracts::usage_records::UsageTurn {
            agent_id: "a1".into(),
            turn_id: format!("t{number}"),
        };
        self.pacing
            .prepare_turn_usage(
                "p",
                Some(&turn),
                &wefton_contracts::model_ids::SeatPool::new(self.runtime, account, None, None),
                false,
                timeout_ms,
                now,
            )
            .unwrap();
        let request = wefton_feature_ports::usage::TurnReservationRequest {
            project_id: "p".into(),
            runtime_plugin_id: self.runtime.into(),
            agent_id: "a1".into(),
            message_id: format!("m{number}"),
            attempt: 1,
            now,
        };
        let lock =
            wefton_state_ports::store::project_lock::ProjectLock::acquire(self.store.as_ref(), "p")
                .unwrap();
        let token = turn_token(&request.message_id, self.runtime);
        let out = self
            .pacing
            .admit_turn(
                &request,
                "agent:a",
                &wefton_contracts::model_ids::SeatPool::new(
                    &request.runtime_plugin_id,
                    account,
                    None,
                    None,
                ),
                false,
                &token,
                &lock,
            )
            .unwrap();
        lock.release().unwrap();
        crate::pacing_compose::wait_for_background_reads();
        out
    }

    fn turn_at_seconds(&self, seconds: u64) {
        use wefton_feature_ports::usage::UsageService;
        let now = UNIX_EPOCH + Duration::from_secs(MORNING + seconds);
        *self.command.clock.0.lock().unwrap() = now;
        let turn = wefton_contracts::usage_records::UsageTurn {
            agent_id: "a1".into(),
            turn_id: format!("s{seconds}"),
        };
        self.pacing
            .prepare_turn_usage("p", Some(&turn), &wefton_contracts::model_ids::SeatPool::new(self.runtime, None, None, None), false, None, now)
            .unwrap();
        crate::pacing_compose::wait_for_background_reads();
    }

    /// The turn started; returns how it was admitted.
    fn started(&self, minutes: u64) -> String {
        use wefton_feature_ports::usage::PreTurnAdmission;
        match self.turn(minutes) {
            PreTurnAdmission::Budget(value) if value.ok => {}
            PreTurnAdmission::Budget(value) => panic!("minute {minutes}: refused {value:?}"),
            PreTurnAdmission::QuotaHeld(hold) => panic!("minute {minutes}: {}", hold.hint),
        }
        let message = JsonValue::String(format!("m{}", self.asked.get()));
        self.store
            .0
            .lock()
            .unwrap()
            .values()
            .find(|row| row.fields.get("messageId") == Some(&message))
            .and_then(|row| match row.fields.get("decision") {
                Some(JsonValue::String(decision)) => Some(decision.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "unmetered".into())
    }

    fn notices(&self, reason: &str) -> usize {
        let reason = JsonValue::String(reason.into());
        let kind = JsonValue::String("notice".into());
        self.store
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|row| {
                row.fields.get("kind") == Some(&kind) && row.fields.get("reason") == Some(&reason)
            })
            .count()
    }
}

#[test]
fn fallback_warning_names_account_and_day() {
    let day = Day::new(Says::ExitsNonZero);
    day.counted(5);
    for minute in 0..4 {
        let _ = day.turn_waiting_as(minute, None, Some("work-account"));
    }
    let messages: Vec<_> = day
        .store
        .0
        .lock()
        .unwrap()
        .values()
        .filter(|row| {
            row.fields.get("reason") == Some(&JsonValue::String("usage_turns_near_limit".into()))
        })
        .filter_map(|row| match row.fields.get("message") {
            Some(JsonValue::String(message)) => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("account work-account")
            && messages[0].contains("day beginning")
            && messages[0].contains("帳戶 work-account")
            && messages[0].contains("當日開始"),
        "{}",
        messages[0]
    );
}

#[test]
fn a_good_reading_still_counts_after_a_failed_try() {
    let day = Day::new(Says::Good(20.0));
    assert_eq!(day.started(0), "admit_live");
    day.says(Says::ExitsNonZero);
    assert_eq!(day.started(10), "admit_live");
    assert_eq!(day.started(50), "admit_live");
    // Older than an hour it no longer counts; the work still goes on.
    assert_eq!(day.started(61), "unmetered");
}

#[test]
fn unreadable_allowance_without_a_cap_notifies_the_leader_once() {
    use wefton_feature_ports::usage::UsageService;
    let day = Day::new(Says::ExitsNonZero);
    assert_eq!(day.started(0), "unmetered");
    assert_eq!(day.started(1), "unmetered");
    let (notices, _) = wefton_state_ports::leader_inbox::peek(day.store.as_ref(), "p");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].kind, "usage_unreadable_uncapped");
    let status = day.pacing.usage_status("p", "human:x").unwrap();
    let text = wefton_usage_rules::present::digest_rows_text_with(&status, &|_| String::new());
    assert!(text.contains("work continues without a daily turn cap"), "{text}");
    day.says(Says::Good(20.0));
    day.started(15);
    day.says(Says::ExitsNonZero);
    assert_eq!(day.started(90), "unmetered");
    let count = || {
        wefton_state_ports::leader_inbox::peek(day.store.as_ref(), "p")
            .0
            .len()
    };
    assert_eq!(count(), 1, "same pool and day after a recovery");
    assert_eq!(day.started(24 * 60), "unmetered");
    assert_eq!(count(), 2, "a new day is a new warning");
}

#[test]
fn a_failed_read_is_tried_again_beside_the_turns_with_growing_pauses() {
    let day = Day::new(Says::ExitsNonZero);
    for half_minutes in 0..100 {
        day.turn_at_seconds(half_minutes * 30);
    }
    let runs = day.command.runs.lock().unwrap().clone();
    let minutes: Vec<u64> = runs
        .iter()
        .map(|(at, _)| (at.duration_since(UNIX_EPOCH).unwrap().as_secs() - MORNING) / 60)
        .collect();
    assert_eq!(minutes, [0, 1, 3, 8, 18, 33, 48]);
    assert!(runs[0].1, "the first read is before the turn");
    assert!(
        runs[1..].iter().all(|(_, in_the_way)| !in_the_way),
        "a turn waited for a source that had failed"
    );
}

#[test]
fn a_day_with_three_hours_of_failed_reads_loses_no_turn() {
    let day = Day::new(Says::Good(30.0));
    let mut live_again = None;
    for step in 0..36 {
        let minutes = step * 10;
        day.says(match minutes {
            60..=110 => Says::ExitsNonZero,
            111..=170 => Says::Unreadable,
            171..=239 => Says::TooSlow,
            _ => Says::Good(35.0),
        });
        let how = day.started(minutes);
        if minutes >= 240 && how == "admit_live" {
            live_again.get_or_insert(minutes);
        }
    }
    assert!(live_again.is_some_and(|at| at <= 260), "{live_again:?}");
}

#[test]
fn a_count_a_person_set_holds_until_local_midnight_and_says_how_to_go_on() {
    use wefton_feature_ports::usage::PreTurnAdmission;
    let day = Day::new(Says::ExitsNonZero);
    let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n));
    *day.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
        "usage".into(),
        JsonValue::Object(BTreeMap::from([
            ("fallback_turns_per_day".into(), number(5)),
            ("display_zone".into(), JsonValue::String("+08:00".into())),
        ])),
    )]));
    for minutes in 0..5 {
        assert_eq!(day.started(minutes), "admit_fallback");
    }
    assert_eq!(day.notices("usage_turns_near_limit"), 1);
    for minutes in [5, 6] {
        let PreTurnAdmission::QuotaHeld(hold) = day.turn(minutes) else {
            panic!("the sixth turn of the day went on");
        };
        assert!(
            hold.hint
                .contains("wefton project limits set usage.fallback_turns_per_day=10 --project p")
                && hold.hint.contains("2026-12-24T16:00:00")
                && hold.hint.contains("5 of the 5"),
            "{}",
            hold.hint
        );
    }
    assert_eq!(day.notices("usage_unreadable"), 1);
    // 00:00 at +08:00 is sixteen hours after the start.
    assert_eq!(day.started(16 * 60 + 1), "admit_fallback");
}

#[test]
fn husage_following_the_raise_command_releases_an_already_over_limit_pool() {
    let day = Day::new(Says::TooSlow);
    day.counted(5);
    day.started(0);
    day.started(1);
    day.counted(1);
    let wefton_feature_ports::usage::PreTurnAdmission::QuotaHeld(hold) = day.turn(2) else {
        panic!("the lower daily count should hold");
    };
    let raised = hold
        .hint
        .split_once("usage.fallback_turns_per_day=")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    day.counted(raised);
    assert_eq!(day.started(3), "admit_fallback");
}

#[test]
fn husage_large_daily_count_accepted_by_project_limits_admits_work() {
    let day = Day::new(Says::TooSlow);
    day.counted(1_500_000);
    assert_eq!(day.started(0), "admit_fallback");
}

#[test]
fn what_a_turn_just_reported_needs_no_probe() {
    let day = Day::new(Says::Good(20.0));
    let state = crate::read_state::read_state(day.state.clone());
    let binding = muse_binding("meta.muse");
    let family = wefton_usage_rules::read_parse::select_family(
        &wefton_usage_rules::read_parse::source_families().unwrap(),
        "meta.muse",
    )
    .unwrap();
    let reported = wefton_usage_rules::read_parse::normalize_read(
        &binding,
        &["short".into(), "weekly".into()],
        &wefton_usage_rules::read_parse::parse_source_output(
            &family,
            r#"{"allowance":{"window":{"usedPercent":40,"resetsAtMs":1800000000000},"weekly":{"usedPercent":40,"resetsAtMs":1800000000000}}}"#,
        ),
    );
    crate::read_state::record_turn_sample(&state, &binding, &reported, day.at(0)).unwrap();
    assert_eq!(day.started(5), "admit_live");
    assert!(day.command.runs.lock().unwrap().is_empty(), "probed anyway");
    // Half an hour on, the report is old and the source is asked again.
    assert_eq!(day.started(31), "admit_live");
    assert_eq!(day.command.runs.lock().unwrap().len(), 1);
}

const GROK_USED_UP: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":100,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":null}"#;
const GROK_OTHER_MODE: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":10,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"capped","usedCents":0},"partialFailure":null}"#;
const GROK_UNLIMITED_UNUSED: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":10,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":null}"#;
const GROK_IN_PART: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":10,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":"billing"}"#;

const GROK_ON_UNUSED: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":10,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"on","usedCents":0},"partialFailure":null}"#;
const GROK_UNLIMITED_SPENT: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":2,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"unlimited","usedCents":125},"partialFailure":null}"#;

#[test]
fn explicit_on_is_said_once_and_admits_an_unused_plan() {
    let day = Day::of("xai.grok", Says::Answers(GROK_ON_UNUSED));
    assert_eq!(day.started(0), "admit_live");
    assert_eq!(day.notices("usage_paid_beyond_plan"), 1);
    day.started(1);
    assert_eq!(day.notices("usage_paid_beyond_plan"), 1);
}

#[test]
fn explicit_extra_spend_checks_the_project_ceiling_without_exhausting_the_plan() {
    use wefton_feature_ports::usage::PreTurnAdmission;
    let answer = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":2,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"on","usedCents":125},"partialFailure":null}"#;
    for ceiling in [0, 125, 126] {
        let day = Day::of("xai.grok", Says::Answers(answer));
        *day.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
            "usage".into(),
            JsonValue::Object(BTreeMap::from([(
                "extra_spend_cents".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(ceiling)),
            )])),
        )]));
        if ceiling > 125 {
            assert_eq!(day.started(0), "admit_live");
        } else {
            let PreTurnAdmission::QuotaHeld(hold) = day.turn(0) else {
                panic!("the project has no paid room");
            };
            assert!(hold.hint.contains("$1.25"));
            assert!(!hold.exhausted);
            assert!(hold.limits.is_empty());
        }
    }
}

#[test]
fn quota_opt_out_keeps_the_paid_spending_ceiling() {
    use wefton_feature_ports::usage::PreTurnAdmission;
    let answer = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":2,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"on","usedCents":125},"partialFailure":null}"#;
    let day = Day::of("xai.grok", Says::Answers(answer));
    assert!(matches!(day.turn(0), PreTurnAdmission::QuotaHeld(_)));
    *day.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
        "usage".into(),
        JsonValue::Object(BTreeMap::from([("block_on_exhausted".into(), JsonValue::Bool(false))])),
    )]));
    let PreTurnAdmission::QuotaHeld(hold) = day.turn(0) else {
        panic!("disabling quota blocking bypassed the paid spending ceiling");
    };
    assert_eq!(hold.window, "extra_spend_cents");
}

#[test]
fn unlimited_is_no_monthly_cap_and_never_a_money_warning() {
    use wefton_feature_ports::usage::PreTurnAdmission;
    // A used-up plan is still held for being used up, but the `unlimited`
    // mode itself warns of nothing and stops nothing.
    let day = Day::of("xai.grok", Says::Answers(GROK_USED_UP));
    assert!(matches!(day.turn(0), PreTurnAdmission::QuotaHeld(_)));
    assert_eq!(day.notices("usage_paid_beyond_plan"), 0);
    // Another cap setting's name is the same news: no warning either.
    day.says(Says::Answers(GROK_OTHER_MODE));
    day.turn(8 * 24 * 60 + 1);
    assert_eq!(day.notices("usage_paid_beyond_plan"), 0);
    let unused = Day::of("xai.grok", Says::Answers(GROK_UNLIMITED_UNUSED));
    assert_eq!(unused.started(0), "admit_live");
    assert_eq!(unused.notices("usage_paid_beyond_plan"), 0);
    // Spent bought credit changes nothing about the mode: no warning,
    // no stop because of it.
    let spent = Day::of("xai.grok", Says::Answers(GROK_UNLIMITED_SPENT));
    assert_eq!(spent.started(0), "admit_live");
    assert_eq!(spent.notices("usage_paid_beyond_plan"), 0);
}

#[test]
fn billing_counts_only_from_an_answer_that_was_accepted() {
    let day = Day::of("xai.grok", Says::Answers(GROK_IN_PART));
    day.turn(0);
    assert_eq!(day.notices("usage_paid_beyond_plan"), 0);
}

#[test]
fn a_failed_look_of_one_account_is_not_said_of_another() {
    use wefton_feature_ports::usage::UsageService;
    let day = Day::of("xai.grok", Says::Answers(GROK_OTHER_MODE));
    day.turn(0);
    let state = crate::read_state::read_state(day.state.clone());
    let mut other = muse_binding("xai.grok");
    other.opaque_source_binding = "source-2".into();
    other.agent_id = Some("a2".into());
    let family = wefton_usage_rules::read_parse::select_family(
        &wefton_usage_rules::read_parse::source_families().unwrap(),
        "xai.grok",
    )
    .unwrap();
    let failed = wefton_usage_rules::read_parse::normalize_read(
        &other,
        &[],
        &wefton_usage_rules::read_parse::parse_source_output(&family, "nonsense"),
    );
    crate::read_state::record_query_failure(
        &state,
        &other,
        &failed,
        day.at(1),
        Some("usage_source_not_signed_in"),
        None,
    )
    .unwrap();
    let status = day.pacing.usage_status("p", "human:x").unwrap();
    let JsonValue::Object(status) = status else {
        panic!("no status");
    };
    let Some(JsonValue::Array(rows)) = status.get("rows") else {
        panic!("no rows");
    };
    let mut seen = 0;
    for row in rows {
        let JsonValue::Object(row) = row else {
            continue;
        };
        if row.get("used_percent") == Some(&JsonValue::Null) {
            continue;
        }
        seen += 1;
        let hint = format!("{:?}", row.get("hint"));
        assert!(!hint.contains("not signed in"), "{hint}");
    }
    assert!(seen > 0, "no row of the account that answered");
}

impl Day {
    fn counted(&self, turns: u64) {
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n));
        *self.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
            "usage".into(),
            JsonValue::Object(BTreeMap::from([(
                "fallback_turns_per_day".into(),
                number(turns),
            )])),
        )]));
    }

    fn said(&self) -> Vec<String> {
        let reason = JsonValue::String("usage_unreadable".into());
        self.store
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|row| row.fields.get("reason") == Some(&reason))
            .filter_map(|row| match row.fields.get("message") {
                Some(JsonValue::String(message)) => Some(message.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_turn_that_gave_up_on_a_running_read_does_not_guess_the_cause() {
    let day = Day::new(Says::TooSlow);
    day.counted(5);
    // Another turn's read is running: this one waits its time and goes on.
    let end = day.pacing.hold_read("source");
    day.turn_waiting(0, Some(400));
    end();
    // Then the read ends and says why.
    day.turn(1);
    let said = day.said();
    assert_eq!(said.len(), 1, "{said:#?}");
    assert!(said[0].contains("(timeout)"), "{said:#?}");
}

#[test]
fn a_source_that_never_recorded_an_attempt_is_still_said() {
    use wefton_feature_ports::usage::UsageService;
    let day = Day::new(Says::TooSlow);
    day.counted(5);
    let now = day.at(0);
    let request = wefton_feature_ports::usage::TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "meta.muse".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 1,
        now,
    };
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(day.store.as_ref(), "p")
            .unwrap();
    day.pacing
        .admit_turn(
            &request,
            "agent:a",
            &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, None, None),
            false,
            &turn_token("m1", "meta.muse"),
            &lock,
        )
        .unwrap();
    lock.release().unwrap();
    crate::pacing_compose::wait_for_background_reads();
    let said = day.said();
    assert_eq!(said.len(), 1, "{said:#?}");
}

/// Two questions can be on their way at once. What the account has is told by
/// the one asked last, however the answers are stored. No clock is read to
/// order them: when a whole question is about to be asked, the store gives it
/// a ticket, and the ticket travels with the question to where its answer is
/// stored.
mod by_the_ticket_asked {
    use super::*;

    const USED_UP: &str = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"description":"Models: Claude Opus 5.5","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0,"reset_time":"2027-06-01T00:00:00Z"}]}]}}}"#;
    const PLENTY: &str = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"description":"Models: Claude Opus 5.5","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"2027-06-01T00:00:00Z"}]}]}}}"#;
    const DISABLED: &str = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"description":"Models: Claude Opus 5.5","buckets":[{"id":"3p-weekly","window":"weekly","disabled":true}]}]}}}"#;

    fn run_ask(
        command: &Arc<Command>,
        query: &Arc<crate::read_query::ReadQuery>,
        runtime: &'static str,
        minutes: u64,
        says: Says,
    ) {
        let at = UNIX_EPOCH + Duration::from_secs(MORNING + minutes * 60);
        // An answer is stored after it was asked for, so the clock never
        // goes back here; a test that puts it back does so itself.
        {
            let mut now = command.clock.0.lock().unwrap();
            *now = (*now).max(at);
        }
        *command.says.lock().unwrap() = says;
        let families = wefton_usage_rules::read_parse::source_families().unwrap();
        let family = wefton_usage_rules::read_parse::select_family(&families, runtime).unwrap();
        // A look that fails says so to the one who asked; the store is
        // what these tests read.
        let _ = crate::read_query::collect_binding(query, &muse_binding(runtime), &family, at);
    }

    /// The read a status or a retry starts, asked at `minutes`.
    fn asker(day: &Day) -> impl Fn(u64, Says) + 'static {
        let (command, query) = (day.command.clone(), day.query.clone());
        let runtime = day.runtime;
        move |minutes, says| run_ask(&command, &query, runtime, minutes, says)
    }

    /// Like [`asker`], but `between` runs at the start of this question's
    /// launch, after its ticket and before its answer is stored. The source's
    /// answer is restored afterwards, so the outer question says what it was
    /// told to say.
    fn ask_with_between(
        day: &Day,
        minutes: u64,
        says: Says,
        between: impl FnOnce() + Send + 'static,
    ) {
        let command = day.command.clone();
        let outer = move || {
            between();
            *command.says.lock().unwrap() = says;
        };
        *day.command.on_launch.lock().unwrap() = Some(Box::new(outer));
        asker(day)(minutes, says);
    }

    fn held(day: &Day, minutes: u64) -> bool {
        use wefton_feature_ports::usage::UsageService;
        day.pacing
            .quota_before_turn(
                "p",
                "human:x",
                &wefton_contracts::model_ids::SeatPool::new(day.runtime, None, Some("claude-opus-5-5"), None),
                false,
                day.at(minutes),
            )
            .unwrap()
            .is_some()
    }

    fn stored(day: &Day) -> wefton_contracts::usage_records::UsageReadSnapshot {
        use wefton_feature_ports::usage_reading::UsageRead;
        crate::read_state::read_state(day.state.clone())
            .snapshot(&muse_binding(day.runtime))
            .unwrap()
    }

    fn at_minutes(minutes: u64) -> std::time::SystemTime {
        UNIX_EPOCH + Duration::from_secs(MORNING + minutes * 60)
    }

    #[test]
    fn same_millisecond_exhausted_then_disabled_holds_nothing() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(0, Says::Answers(PLENTY));
        // Asked first, answered second: the disabled answer is newer by
        // ticket, though both share the millisecond.
        ask_with_between(&day, 10, Says::Answers(USED_UP), move || {
            ask(10, Says::Answers(DISABLED));
        });
        assert!(!held(&day, 11), "{:?}", stored(&day).last_good_readings);
    }

    #[test]
    fn same_millisecond_disabled_then_exhausted_holds() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(0, Says::Answers(PLENTY));
        // Asked first, answered second: the exhausted answer is newer by
        // ticket, though both share the millisecond.
        ask_with_between(&day, 10, Says::Answers(DISABLED), move || {
            ask(10, Says::Answers(USED_UP));
        });
        assert!(held(&day, 11), "{:?}", stored(&day).last_good_readings);
    }

    #[test]
    fn a_clock_put_back_three_hours_between_questions_changes_nothing() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(240, Says::Answers(USED_UP));
        *day.command.clock.0.lock().unwrap() = at_minutes(60);
        ask(60, Says::Answers(DISABLED));
        assert!(!held(&day, 241), "{:?}", stored(&day).last_good_readings);
    }

    #[test]
    fn a_clock_put_forward_three_hours_between_questions_changes_nothing() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(60, Says::Answers(USED_UP));
        ask(240, Says::Answers(DISABLED));
        assert!(!held(&day, 241), "{:?}", stored(&day).last_good_readings);
    }

    #[test]
    fn an_answer_committed_after_the_clock_came_back_still_loses() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(0, Says::Answers(PLENTY));
        let clock = day.command.clock.clone();
        let later = asker(&day);
        // Asked first at 09:00, answered after the clock went to 12:00 for
        // the newer question and came back: the ticket decides, not the clock.
        ask_with_between(&day, 60, Says::Answers(USED_UP), move || {
            *clock.0.lock().unwrap() = at_minutes(240);
            later(240, Says::Answers(DISABLED));
            *clock.0.lock().unwrap() = at_minutes(60);
        });
        assert!(!held(&day, 241), "{:?}", stored(&day).last_good_readings);
    }

    #[test]
    fn the_order_holds_when_the_write_has_to_be_tried_again() {
        let day = Day::of("google.agy", Says::Answers(PLENTY));
        let ask = asker(&day);
        ask(0, Says::Answers(PLENTY));
        // The newer answer is stored between the older one's ticket and its
        // write; the retry reads it again and drops the older answer.
        ask_with_between(&day, 4, Says::Answers(USED_UP), move || {
            budget_map_admission_hook(Box::new(move || ask(5, Says::Answers(DISABLED))));
        });
        assert!(!held(&day, 6), "{:?}", stored(&day).last_good_readings);
        assert_eq!(stored(&day).health.latest_attempt.observed_at_utc, day.at(5));
    }

    #[test]
    fn an_older_failure_landing_late_touches_nothing() {
        use wefton_contracts::usage_records::ReadAttemptStatus;
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        // Asked first, answered second: the failure is older by ticket and
        // changes nothing, though both share the millisecond.
        let later = asker(&day);
        ask_with_between(&day, 10, Says::ExitsNonZero, move || {
            later(10, Says::Answers(USED_UP));
        });
        let after = stored(&day);
        assert_eq!(
            after.health.latest_attempt.status,
            ReadAttemptStatus::Success,
            "{after:?}"
        );
        assert_eq!(after.attempts.len(), 1, "{after:?}");
        assert!(
            after
                .last_good_readings
                .iter()
                .any(|row| row.used_percent == Some(100.0)),
            "{after:?}"
        );
        assert!(held(&day, 11), "{after:?}");
    }

    #[test]
    fn a_success_asked_before_a_failure_brings_rows_but_keeps_its_health() {
        use wefton_contracts::usage_records::ReadAttemptStatus;
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        // Asked first, answered second: the success brings its rows but is
        // older than the failure by ticket, so the failure's health stays.
        let later = asker(&day);
        // The gap stays inside the freshness bound: this test orders by
        // ticket, and an exhausted sample older than an hour no longer
        // binds since holds retire on current readings.
        ask_with_between(&day, 60, Says::Answers(USED_UP), move || {
            later(100, Says::ExitsNonZero);
        });
        let after = stored(&day);
        assert_eq!(
            after.health.latest_attempt.status,
            ReadAttemptStatus::Failed,
            "{after:?}"
        );
        assert!(
            after
                .last_good_readings
                .iter()
                .any(|row| row.used_percent == Some(100.0)),
            "{after:?}"
        );
        // The rows the late success brought still bind the pool, while the
        // newer failure's health stays on the record.
        assert!(held(&day, 101), "{after:?}");
    }

    #[test]
    fn a_disabled_pool_the_newest_answer_no_longer_names_shows_nothing() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(0, Says::Answers(USED_UP));
        // Asked first, answered second: the disabled answer is newer by
        // ticket and replaces the exhausted pool outright.
        ask_with_between(&day, 10, Says::Answers(USED_UP), move || {
            ask(10, Says::Answers(DISABLED));
        });
        let after = stored(&day);
        assert!(after.readings.is_empty(), "{after:?}");
        assert!(after.last_good_readings.is_empty(), "{after:?}");
        assert!(!held(&day, 11), "{after:?}");
    }

    #[test]
    fn a_question_that_dies_between_ticket_and_answer_leaves_a_harmless_hole() {
        let day = Day::of("google.agy", Says::Answers(USED_UP));
        let ask = asker(&day);
        ask(0, Says::Answers(PLENTY));
        let reads = crate::read_state::read_state(day.state.clone());
        let lost = crate::read_state::take_asked_ticket(&reads, &muse_binding("google.agy"))
            .expect("ticket");
        assert!(lost > 0);
        ask(10, Says::Answers(USED_UP));
        assert!(held(&day, 11), "{:?}", stored(&day).last_good_readings);
    }
}

/// Every vendor's usage is really read. Fake vendors speak the
/// samples byte by byte; a reader that is asked and gives nothing, or not
/// in a form we know, is a recorded failure with time and cause.
mod every_vendor_is_really_read {
    use super::*;
    use wefton_feature_ports::usage::UsageService;
    use wefton_feature_ports::usage_reading::UsageRead;

    fn t0() -> std::time::SystemTime {
        UNIX_EPOCH + Duration::from_secs(MORNING)
    }

    /// The bytes of `antigravity usage --output-format json` 1.5.30, signed
    /// in: two pools with different resets.
    const AGY_REAL: &str =
        include_str!("../../../../usage-rules/tests/it/fixtures/agy_usage_real_1_5_30.json");
    /// The `premium_interactions` of `account.getQuota` 1.0.127, word for
    /// word: 1256 of 1500 used, then 1500 of 1500.
    const COPILOT_BEFORE: &str = r#"{"isUnlimitedEntitlement": false, "entitlementRequests": 1500, "usedRequests": 1256, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 16.3, "resetDate": "2027-01-01T00:00:00.000Z", "hasQuota": true, "tokenBasedBilling": true, "overageEntitlement": 0}"#;
    const COPILOT_EMPTY: &str = r#"{"isUnlimitedEntitlement": false, "entitlementRequests": 1500, "usedRequests": 1500, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 0, "resetDate": "2027-01-01T00:00:00.000Z", "hasQuota": false, "tokenBasedBilling": true, "overageEntitlement": 0}"#;
    /// A correctly framed version-4 answer whose needed fields are missing.
    const COPILOT_UNREADABLE: &str = r#"{}"#;
    const COPILOT_UNLIMITED: &str = r#"{"isUnlimitedEntitlement": true}"#;

    fn copilot_frames(premium: &str) -> String {
        let frame = |body: String| format!("Content-Length: {}\r\n\r\n{body}", body.len());
        frame(r#"{"jsonrpc":"2.0","id":1,"result":{"message":"pong","protocolVersion":4}}"#.into())
            + &frame(format!(
                r#"{{"jsonrpc":"2.0","id":2,"result":{{"quotaSnapshots":{{"premium_interactions":{premium}}}}}}}"#
            ))
    }

    fn copilot_says(premium: &str) -> Says {
        Says::Answers(Box::leak(copilot_frames(premium).into_boxed_str()))
    }

    fn families() -> Vec<wefton_usage_rules::read_parse::SourceFamily> {
        wefton_usage_rules::read_parse::source_families().unwrap()
    }

    fn family_of(runtime: &str) -> wefton_usage_rules::read_parse::SourceFamily {
        wefton_usage_rules::read_parse::select_family(&families(), runtime).unwrap()
    }

    fn binding_of(runtime: &str, opaque: &str) -> wefton_contracts::usage_records::UsageBinding {
        wefton_contracts::usage_records::UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: runtime.into(),
            opaque_source_binding: opaque.into(),
            pool_model_associations: Vec::new(),
            selected_at: UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        }
    }

    fn stored(day: &Day, runtime: &str) -> wefton_contracts::usage_records::UsageReadSnapshot {
        crate::read_state::read_state(day.state.clone())
            .snapshot(&binding_of(runtime, "source"))
            .unwrap()
    }

    fn ports(day: &Day) -> std::sync::Arc<dyn wefton_state_ports::store::StatePorts> {
        day.state.clone()
    }

    fn runs(day: &Day) -> usize {
        day.command.runs.lock().unwrap().len()
    }

    fn hints_of(status: &JsonValue, runtime: &str) -> Vec<String> {
        let JsonValue::Object(status) = status else {
            return Vec::new();
        };
        let Some(JsonValue::Array(rows)) = status.get("rows") else {
            return Vec::new();
        };
        rows.iter()
            .filter_map(|row| {
                let JsonValue::Object(row) = row else {
                    return None;
                };
                if row.get("runtime") != Some(&JsonValue::String(runtime.into())) {
                    return None;
                }
                match row.get("hint") {
                    Some(JsonValue::String(hint)) => Some(hint.clone()),
                    _ => None,
                }
            })
            .collect()
    }

    #[test]
    fn agy_real_bytes_read_two_pools_with_their_resets() {
        let day = Day::of("google.agy", Says::Answers(AGY_REAL));
        day.turn(0);
        let after = stored(&day, "google.agy");
        let seen: Vec<_> = after
            .readings
            .iter()
            .map(|row| {
                (
                    row.quota.pool.as_str(),
                    row.quota.window.as_str(),
                    row.used_percent.unwrap(),
                    row.reset_at_utc.unwrap(),
                )
            })
            .collect();
        assert_eq!(seen.len(), 3);
        assert_eq!((seen[0].0, seen[0].1), ("gemini", "weekly"));
        assert!((seen[0].2 - 91.19689166545868).abs() < 1e-9);
        assert_eq!((seen[1].0, seen[1].1), ("gemini", "five_hour"));
        assert_eq!((seen[2].0, seen[2].1), ("3p", "weekly"));
        assert_eq!(seen[2].2, 100.0);
        assert_ne!(seen[0].3, seen[2].3);
        assert!(
            after.readings[0]
                .quota
                .model_scope
                .as_deref()
                .unwrap()
                .contains("Gemini Neon")
        );
    }

    #[test]
    fn copilot_quota_reads_without_a_model_turn() {
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::of("github.copilot", copilot_says(COPILOT_BEFORE));
        assert_eq!(day.started(0), "admit_live");
        let after = stored(&day, "github.copilot");
        assert_eq!(after.readings.len(), 1);
        assert_eq!(after.readings[0].quota.pool, "premium requests");
        assert!((after.readings[0].used_percent.unwrap() - 83.7).abs() < 1e-9);
        // At 100 % the pool holds, still with no model turn anywhere.
        day.says(copilot_says(COPILOT_EMPTY));
        day.at(60);
        assert!(matches!(day.turn(1), PreTurnAdmission::QuotaHeld(_)));
    }

    fn enable_pacing(day: &Day) {
        *day.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
            "usage".into(),
            JsonValue::Object(BTreeMap::from([(
                "pacing".into(),
                JsonValue::Object(BTreeMap::from([("enabled".into(), JsonValue::Bool(true))])),
            )])),
        )]));
    }

    const GROK_PAID: &str = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":2,"resetsAt":"2027-01-01T00:00:00Z","payAsYouGo":{"mode":"on","usedCents":125}}"#;

    #[test]
    fn husage_pacing_agrees_at_codex_turn_and_seat_selection() {
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::of(
            "openai.codex",
            Says::Answers(
                r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":63,"windowDurationMins":10080,"resetsAt":1798372800}}}}"#,
            ),
        );
        enable_pacing(&day);
        let PreTurnAdmission::QuotaHeld(hold) = day.turn(0) else {
            panic!("above the weekly pacing line");
        };
        assert!(!hold.exhausted);
        let seat = day
            .pacing
            .quota_peek(
                "p",
                Some("a1"),
                &wefton_contracts::model_ids::SeatPool::new(day.runtime, None, None, None),
                t0(),
            )
            .unwrap();
        assert_eq!(seat, Some(hold));
    }

    #[test]
    fn husage_paced_turn_reports_the_time_work_can_resume() {
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::new(Says::Good(69.0));
        enable_pacing(&day);
        let PreTurnAdmission::QuotaHeld(hold) = day.turn(0) else {
            panic!("above the weekly pacing line");
        };
        let reset = t0() + Duration::from_secs(3 * 86_400);
        let until = wefton_usage_rules::default_pools::pace_allows_at("weekly", 69.0, reset);
        assert!(until < reset);
        assert_eq!(hold.resets_at, Some(until), "{}", hold.hint);
    }

    #[test]
    fn husage_status_refreshes_old_windows_and_retries_a_failed_refresh() {
        let day = Day::of("github.copilot", copilot_says(COPILOT_BEFORE));
        let status = || day.pacing.usage_status("p", "human:x").unwrap();
        status();
        assert_eq!(runs(&day), 1);
        day.says(Says::TooSlow);
        day.at(61);
        let failed = status();
        assert_eq!(
            runs(&day),
            2,
            "a saved window must not prevent a refresh forever"
        );
        let notes = hints_of(&failed, day.runtime).join(" ");
        assert!(notes.contains("not readable since"), "{notes}");
        assert!(!notes.contains("reported by a turn"), "{notes}");
        day.says(copilot_says(COPILOT_EMPTY));
        status();
        assert_eq!(runs(&day), 2, "respect the retry pause");
        day.at(62);
        status();
        assert_eq!(runs(&day), 3);
        assert_eq!(
            stored(&day, day.runtime).readings[0].remaining_percent,
            Some(0.0)
        );
    }

    #[test]
    fn husage_unlimited_status_does_not_say_not_read_yet() {
        let day = Day::of("github.copilot", copilot_says(COPILOT_UNLIMITED));
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        let text = wefton_usage_rules::present::json_text(&status);
        assert!(text.contains("usage_no_limit"), "{text}");
        assert!(!text.contains("not read yet"), "{text}");
    }

    #[test]
    fn husage_delayed_unlimited_answer_keeps_its_own_good_hour() {
        let day = Day::of("github.copilot", copilot_says(COPILOT_UNLIMITED));
        day.counted(1);
        let command = day.command.clone();
        let query = day.query.clone();
        let runtime = day.runtime;
        *day.command.on_launch.lock().unwrap() = Some(Box::new(move || {
            *command.says.lock().unwrap() = Says::TooSlow;
            let _ = crate::read_query::collect_binding(
                &query,
                &binding_of(runtime, "source"),
                &family_of(runtime),
                t0(),
            );
            *command.says.lock().unwrap() = copilot_says(COPILOT_UNLIMITED);
        }));
        day.pacing.usage_status("p", "human:x").unwrap();
        day.says(Says::TooSlow);
        assert_eq!(runs(&day), 2);
        assert_eq!(day.started(0), "unmetered");
        assert!(matches!(
            day.turn(61),
            wefton_feature_ports::usage::PreTurnAdmission::QuotaHeld(_)
        ));
    }

    #[test]
    fn husage_expired_unlimited_answer_stops_exempting_turns_from_the_cap() {
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::of("github.copilot", copilot_says(COPILOT_UNLIMITED));
        // The day includes both earlier starts when the reading expires.
        day.counted(3);
        assert_eq!(day.started(0), "unmetered");
        day.says(Says::TooSlow);
        assert_eq!(day.started(5), "unmetered", "still within the good hour");
        assert_eq!(day.started(61), "admit_fallback");
        assert!(matches!(day.turn(62), PreTurnAdmission::QuotaHeld(_)));
        let now = day.at(62);
        let hold = day
            .pacing
            .quota_peek(
                "p",
                Some("a1"),
                &wefton_contracts::model_ids::SeatPool::new(day.runtime, None, None, None),
                now,
            )
            .unwrap();
        assert_eq!(hold.unwrap().window, "turns_today");
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        let text = wefton_usage_rules::present::json_text(&status);
        assert!(text.contains(r#""mode":"fallback""#), "{text}");
        assert!(!text.contains("usage_no_limit"), "{text}");
        day.says(copilot_says(COPILOT_UNLIMITED));
        day.at(80);
        day.pacing.usage_status("p", "human:x").unwrap();
        assert_eq!(day.started(81), "unmetered");
    }

    #[test]
    fn husage_failed_refresh_cannot_lift_an_explicit_grok_spending_hold() {
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::of("xai.grok", Says::Answers(GROK_PAID));
        assert!(matches!(day.turn(0), PreTurnAdmission::QuotaHeld(_)));
        day.says(Says::TooSlow);
        let PreTurnAdmission::QuotaHeld(hold) = day.turn(1) else {
            panic!("a failed refresh let the paid turn start");
        };
        assert_eq!(hold.window, "extra_spend_cents");
        assert!(!hold.exhausted);
        day.says(Says::Answers(GROK_ON_UNUSED));
        day.turn_at_seconds(180);
        assert_eq!(day.started(4), "admit_live");
    }

    #[test]
    fn husage_seat_cannot_bypass_paid_limit_when_quota_is_disabled() {
        let day = Day::of("xai.grok", Says::Answers(GROK_PAID));
        *day.policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([(
            "usage".into(),
            JsonValue::Object(BTreeMap::from([(
                "block_on_exhausted".into(),
                JsonValue::Bool(false),
            )])),
        )]));
        let wefton_feature_ports::usage::PreTurnAdmission::QuotaHeld(hold) = day.turn(0) else {
            panic!("paid turn should not start");
        };
        let seat = day
            .pacing
            .quota_peek(
                "p",
                Some("a1"),
                &wefton_contracts::model_ids::SeatPool::new(day.runtime, None, None, None),
                t0(),
            )
            .unwrap();
        assert_eq!(seat, Some(hold));
    }

    #[test]
    fn a_reader_that_hangs_is_a_recorded_failure_with_time_and_cause() {
        let day = Day::of("google.agy", Says::TooSlow);
        day.turn(0);
        let after = stored(&day, "google.agy");
        assert!(after.readings.is_empty());
        let reason = after.health.latest_attempt.reason.as_deref().unwrap();
        assert!(reason.contains("timeout"), "{reason}");
        let (since, _) = crate::read_state::unreadable_since(&after).unwrap();
        assert_eq!(since, t0());
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        assert!(
            hints_of(&status, "google.agy")
                .iter()
                .any(|hint| hint.contains("not readable since")),
            "{status:?}"
        );
    }

    #[test]
    fn rubbish_is_a_recorded_failure_in_words_we_know() {
        let day = Day::of("google.agy", Says::Unreadable);
        day.turn(0);
        let after = stored(&day, "google.agy");
        let reason = after.health.latest_attempt.reason.as_deref().unwrap();
        assert!(reason.contains("parse_failure"), "{reason}");
        let (en, _) = wefton_usage_rules::answers::failure_text("google.agy", reason);
        assert!(en.contains("not in a form"), "{en}");
    }

    #[test]
    fn a_missing_reader_is_a_recorded_failure() {
        let day = Day::ask(
            "google.agy",
            Says::Answers(AGY_REAL),
            Some("usage_source_executable_missing"),
        );
        day.turn(0);
        let after = stored(&day, "google.agy");
        let reason = after.health.latest_attempt.reason.as_deref().unwrap();
        assert!(reason.contains("executable_missing"), "{reason}");
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        assert!(
            hints_of(&status, "google.agy")
                .iter()
                .any(|hint| hint.contains("program is missing")),
            "{status:?}"
        );
    }

    #[test]
    fn an_unsigned_in_reader_names_its_sign_in() {
        for (runtime, login) in [
            ("google.agy", "wefton login agy"),
            ("github.copilot", "wefton login copilot"),
            ("xai.grok", "wefton login grok"),
        ] {
            let day = Day::ask(
                runtime,
                Says::Answers(AGY_REAL),
                Some("usage_source_not_signed_in"),
            );
            day.turn(0);
            let after = stored(&day, runtime);
            let reason = after.health.latest_attempt.reason.as_deref().unwrap();
            assert!(reason.contains("not_signed_in"), "{runtime}: {reason}");
            let status = day.pacing.usage_status("p", "human:x").unwrap();
            assert!(
                hints_of(&status, runtime)
                    .iter()
                    .any(|hint| hint.contains(login)),
                "{runtime}: {status:?}"
            );
        }
    }

    #[test]
    fn a_failed_read_is_not_asked_again_inside_its_pause() {
        let day = Day::of("google.agy", Says::TooSlow);
        day.pacing.usage_status("p", "human:x").unwrap();
        assert_eq!(runs(&day), 1);
        // Inside the one-minute pause the stored answer stands, unasked.
        day.pacing.usage_status("p", "human:x").unwrap();
        assert_eq!(runs(&day), 1);
        day.at(2);
        day.pacing.usage_status("p", "human:x").unwrap();
        assert_eq!(runs(&day), 2);
    }

    #[test]
    fn read_now_returns_unknown_with_cause_and_never_fails() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("google.agy", Says::Answers(AGY_REAL));
        let binding = binding_of("google.agy", "source");
        let family = family_of("google.agy");
        match read_now(&day.query, &binding, &family, Duration::from_secs(45), t0()) {
            FreshRead::Fresh { windows, .. } => {
                assert_eq!(windows.len(), 3);
                assert_eq!(windows[0].pool, "gemini");
                assert_eq!(windows[2].pool, "3p");
            }
            FreshRead::Unknown { cause, .. } => panic!("unknown: {cause}"),
        }
        let slow = Day::of("google.agy", Says::TooSlow);
        match read_now(
            &slow.query,
            &binding,
            &family,
            Duration::from_secs(45),
            t0(),
        ) {
            FreshRead::Unknown { cause, snapshot } => {
                assert!(cause.contains("timed_out"), "{cause}");
                assert!(snapshot.readings.is_empty());
            }
            FreshRead::Fresh { .. } => panic!("a hanging reader reads nothing"),
        }
        // Even a zero bound asks (clamped to one second), never panics.
        match read_now(&day.query, &binding, &family, Duration::ZERO, t0()) {
            FreshRead::Fresh { .. } => {}
            FreshRead::Unknown { cause, .. } => panic!("unknown: {cause}"),
        }
    }

    #[test]
    fn unreadable_since_spans_the_trailing_failures() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("google.agy", Says::TooSlow);
        let binding = binding_of("google.agy", "source");
        let family = family_of("google.agy");
        let bound = Duration::from_secs(45);
        let at = |minutes: u64| t0() + Duration::from_secs(minutes * 60);
        // Two failures, a success, then two more failures, one store.
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(0)),
            FreshRead::Unknown { .. }
        ));
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(5)),
            FreshRead::Unknown { .. }
        ));
        day.says(Says::Answers(AGY_REAL));
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(10)),
            FreshRead::Fresh { .. }
        ));
        day.says(Says::TooSlow);
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(20)),
            FreshRead::Unknown { .. }
        ));
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(25)),
            FreshRead::Unknown { .. }
        ));
        let after = crate::read_state::read_state(day.state.clone())
            .snapshot(&binding)
            .unwrap();
        let (since, _) = crate::read_state::unreadable_since(&after).unwrap();
        assert_eq!(since, at(20));
        // A later success clears the verdict.
        day.says(Says::Answers(AGY_REAL));
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, at(30)),
            FreshRead::Fresh { .. }
        ));
        let after = crate::read_state::read_state(day.state.clone())
            .snapshot(&binding)
            .unwrap();
        assert!(crate::read_state::unreadable_since(&after).is_none());
    }

    #[test]
    fn binding_readabilities_reports_recorded_state() {
        use crate::read_now::read_now;
        use std::time::Duration;
        let day = Day::of("google.agy", Says::TooSlow);
        let family = family_of("google.agy");
        let bound = Duration::from_secs(45);
        let good = binding_of("google.agy", "good");
        let bad = binding_of("google.agy", "bad");
        let _ = read_now(&day.query, &bad, &family, bound, t0());
        day.says(Says::Answers(AGY_REAL));
        let _ = read_now(&day.query, &good, &family, bound, t0());
        let rows = crate::read_state::binding_readabilities(&ports(&day), "p").unwrap();
        assert_eq!(rows.len(), 2);
        let bad_row = rows
            .iter()
            .find(|row| row.opaque_source_binding == "bad")
            .unwrap();
        assert!(!bad_row.readable);
        assert_eq!(bad_row.since, Some(t0()));
        assert!(bad_row.cause.as_deref().unwrap().contains("timeout"));
        let good_row = rows
            .iter()
            .find(|row| row.opaque_source_binding == "good")
            .unwrap();
        assert!(good_row.readable);
        assert_eq!(good_row.since, None);
    }

    #[test]
    fn grok_unlimited_says_no_monthly_cap_in_status() {
        let day = Day::of("xai.grok", Says::Answers(GROK_UNLIMITED_UNUSED));
        day.turn(0);
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        assert!(
            hints_of(&status, "xai.grok").iter().any(|hint| hint.contains(
                wefton_usage_rules::answers::GROK_NO_MONTHLY_CAP_EN
            )),
            "{status:?}"
        );
    }

    #[test]
    fn review_r2_empty_agy_buckets_are_not_a_fresh_answer() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("google.agy", Says::Answers(AGY_REAL));
        let binding = binding_of("google.agy", "source");
        let family = family_of("google.agy");
        let bound = Duration::from_secs(45);
        assert!(matches!(read_now(&day.query, &binding, &family, bound, t0()), FreshRead::Fresh { .. }));
        let before = stored(&day, "google.agy");
        day.says(Says::Answers(r#"{"status":"SUCCESS","command":{"data":{"groups":[{"description":"Models: Claude Opus 5.5","buckets":[]}]}}}"#));
        let result = read_now(&day.query, &binding, &family, bound, t0() + Duration::from_secs(60));
        assert!(matches!(result, FreshRead::Unknown { .. }), "empty buckets: {result:?}");
        assert_eq!(stored(&day, "google.agy").readings, before.readings);
    }

    #[test]
    fn r2_unreadable_copilot_answer_is_a_failed_reading() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("github.copilot", copilot_says(COPILOT_BEFORE));
        let binding = binding_of("github.copilot", "source");
        let family = family_of("github.copilot");
        let bound = Duration::from_secs(45);
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, t0()),
            FreshRead::Fresh { .. }
        ));
        day.says(copilot_says(COPILOT_UNREADABLE));
        let at1 = t0() + Duration::from_secs(60);
        match read_now(&day.query, &binding, &family, bound, at1) {
            FreshRead::Unknown { cause, .. } => {
                assert!(cause.contains("not_readable"), "{cause}");
            }
            FreshRead::Fresh { .. } => panic!("an unreadable answer is never fresh"),
        }
        let after = stored(&day, "github.copilot");
        // The earlier good reading stands: nothing stored is replaced.
        assert_eq!(after.readings.len(), 1, "{after:?}");
        assert_eq!(after.last_good_readings.len(), 1, "{after:?}");
        assert!(matches!(
            after.health.latest_attempt.status,
            wefton_contracts::usage_records::ReadAttemptStatus::Failed
        ));
        let (since, _) = crate::read_state::unreadable_since(&after).unwrap();
        assert_eq!(since, at1);
    }

    #[test]
    fn r2_unreadable_answer_never_clears_an_earlier_failure() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("github.copilot", Says::TooSlow);
        let binding = binding_of("github.copilot", "source");
        let family = family_of("github.copilot");
        let bound = Duration::from_secs(45);
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, t0()),
            FreshRead::Unknown { .. }
        ));
        day.says(copilot_says(COPILOT_UNREADABLE));
        assert!(matches!(
            read_now(
                &day.query,
                &binding,
                &family,
                bound,
                t0() + Duration::from_secs(60)
            ),
            FreshRead::Unknown { .. }
        ));
        let after = stored(&day, "github.copilot");
        assert!(matches!(
            after.health.latest_attempt.status,
            wefton_contracts::usage_records::ReadAttemptStatus::Failed
        ));
        let reason = after.health.latest_attempt.reason.as_deref().unwrap();
        assert!(reason.contains("not_readable"), "{reason}");
        assert_eq!(after.attempts.len(), 2);
    }

    #[test]
    fn r2_launch_context_failure_is_recorded_with_time_and_cause() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::ask_full("google.agy", Says::Answers(AGY_REAL), None, true);
        let binding = binding_of("google.agy", "source");
        let family = family_of("google.agy");
        match read_now(&day.query, &binding, &family, Duration::from_secs(45), t0()) {
            FreshRead::Unknown { cause, .. } => {
                assert!(cause.contains("usage_scoped_launcher_unavailable"), "{cause}");
            }
            FreshRead::Fresh { .. } => panic!("a read that never launched reads nothing"),
        }
        let after = stored(&day, "google.agy");
        assert!(matches!(
            after.health.latest_attempt.status,
            wefton_contracts::usage_records::ReadAttemptStatus::Failed
        ));
        let (since, _) = crate::read_state::unreadable_since(&after).unwrap();
        assert_eq!(since, t0());
    }

    #[test]
    fn r2_probe_contention_is_no_vendor_failure() {
        use crate::read_now::{FreshRead, read_now};
        use std::time::Duration;
        let day = Day::of("github.copilot", copilot_says(COPILOT_BEFORE));
        let binding = binding_of("github.copilot", "source");
        let family = family_of("github.copilot");
        let bound = Duration::from_secs(45);
        assert!(matches!(
            read_now(&day.query, &binding, &family, bound, t0()),
            FreshRead::Fresh { .. }
        ));
        let attempts = stored(&day, "github.copilot").attempts.len();
        // Another probe runs: this question goes away without a record.
        day.says(Says::ProbeBusy);
        match read_now(
            &day.query,
            &binding,
            &family,
            bound,
            t0() + Duration::from_secs(60),
        ) {
            FreshRead::Unknown { cause, .. } => {
                assert_eq!(cause, "usage_probe_running");
            }
            FreshRead::Fresh { .. } => panic!("a refused probe reads nothing"),
        }
        let after = stored(&day, "github.copilot");
        assert!(matches!(
            after.health.latest_attempt.status,
            wefton_contracts::usage_records::ReadAttemptStatus::Success
        ));
        assert_eq!(after.attempts.len(), attempts, "{after:?}");
        assert_eq!(after.readings.len(), 1, "{after:?}");
    }

    #[test]
    fn r2_unlimited_copilot_is_no_limit_and_never_holds() {
        use crate::read_now::read_now;
        use std::time::Duration;
        use wefton_feature_ports::usage::PreTurnAdmission;
        let day = Day::of("github.copilot", copilot_says(COPILOT_UNLIMITED));
        day.counted(1);
        for minutes in 0..3 {
            assert!(
                !matches!(day.turn(minutes), PreTurnAdmission::QuotaHeld(_)),
                "an unlimited account never holds a seat"
            );
        }
        let after = stored(&day, "github.copilot");
        assert!(after.readings.is_empty(), "{after:?}");
        assert!(matches!(
            after.health.latest_attempt.status,
            wefton_contracts::usage_records::ReadAttemptStatus::Success
        ));
        let binding = binding_of("github.copilot", "source");
        assert!(crate::read_state::unlimited_answer(&ports(&day), &binding, day.at(3)).unwrap());
        let status = day.pacing.usage_status("p", "human:x").unwrap();
        let JsonValue::Object(status) = &status else {
            panic!("{status:?}");
        };
        let Some(JsonValue::Array(rows)) = status.get("rows") else {
            panic!("{status:?}");
        };
        let mut seen = 0;
        for row in rows {
            let JsonValue::Object(row) = row else {
                continue;
            };
            if row.get("runtime") != Some(&JsonValue::String("github.copilot".into())) {
                continue;
            }
            seen += 1;
            assert_eq!(
                row.get("no_limit"),
                Some(&JsonValue::Bool(true)),
                "{row:?}"
            );
            assert_eq!(
                row.get("reason"),
                Some(&JsonValue::String("usage_no_limit".into())),
                "{row:?}"
            );
            assert_ne!(
                row.get("mode"),
                Some(&JsonValue::String("fallback".into())),
                "{row:?}"
            );
        }
        assert!(seen > 0, "no row of the unlimited account: {status:?}");
        // A later limited answer clears the flag again.
        day.says(copilot_says(COPILOT_BEFORE));
        let family = family_of("github.copilot");
        let _ = read_now(
            &day.query,
            &binding,
            &family,
            Duration::from_secs(45),
            day.at(70),
        );
        assert!(!crate::read_state::unlimited_answer(&ports(&day), &binding, day.at(70)).unwrap());
        assert_eq!(stored(&day, "github.copilot").readings.len(), 1);
    }
}
