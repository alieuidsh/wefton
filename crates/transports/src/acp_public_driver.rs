struct PublicDriver(Arc<Driver>);

impl Drop for PublicDriver {
    fn drop(&mut self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = self.0.close(TreeCloseMode::Cancel, &deadline(2_000));
        }));
    }
}

impl AcpDriver for PublicDriver {
    fn probe(&self, now: SystemTime) -> DriverCapabilityReport {
        let initialized = self
            .0
            .initialize(&deadline(rpc_client::default_request_timeout_ms()));
        DriverCapabilityReport {
            status: if initialized.is_ok() {
                ProbeStatus::Unverified
            } else {
                ProbeStatus::Incompatible
            },
            runtime_version: initialized
                .as_ref()
                .ok()
                .and_then(|v| v["agentInfo"]["version"].as_str())
                .unwrap_or_default()
                .into(),
            protocol_version: initialized
                .as_ref()
                .ok()
                .map(|v| v["protocolVersion"].to_string()),
            platform: ProbePlatform {
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
            },
            tested_at: now,
            expires_at: now + Duration::from_millis(probe_report_ttl_ms()),
            features: BTreeMap::new(),
            evidence: initialized
                .err()
                .map(|err| err.message)
                .into_iter()
                .collect(),
        }
    }

    fn start_session(&self, cwd: &Path, servers: &[JsonValue]) -> Result<String> {
        self.0.create(
            cwd,
            servers,
            None,
            &deadline(rpc_client::default_request_timeout_ms()),
        )
    }

    fn resume_session(&self, id: &str, cwd: &Path, servers: &[JsonValue]) -> Result<String> {
        self.0.create(
            cwd,
            servers,
            Some(id),
            &deadline(rpc_client::default_request_timeout_ms()),
        )
    }

    fn last_update_at(&self, id: &str) -> Option<SystemTime> {
        lock(&self.0.session(id).ok()?.state).last_update
    }

    fn send_turn(&self, id: &str, text: &str) -> Result<TurnAcceptance> {
        let session = self.0.session(id)?;
        let turn_id = format!("acp-{}", self.0.sequence.fetch_add(1, Ordering::Relaxed));
        let turn = self.0.begin(&session, turn_id.clone(), true)?;
        let (driver, id, text) = (self.0.clone(), id.to_owned(), text.to_owned());
        let (accepted, receipt) = mpsc::channel();
        let (worker_session, worker_turn) = (session.clone(), turn.clone());
        let bound = deadline(rpc_client::default_request_timeout_ms());
        let worker_bound = bound.clone();
        if std::thread::Builder::new()
            .name("acp-prompt".into())
            .spawn(move || {
                let _cleanup = TurnGuard {
                    driver: &driver,
                    session: &worker_session,
                    turn: &worker_turn,
                    bound: &worker_bound,
                };
                driver.prompt(
                    &worker_session,
                    &worker_turn,
                    &id,
                    &text,
                    &worker_bound,
                    &mut || {
                        let _ = accepted.send(());
                    },
                );
            })
            .is_err()
        {
            let err = error(
                ErrorCode::IoError,
                "Could not start ACP prompt worker",
                "acp_worker_failed",
            );
            lock(&turn.state).done = Some(Err(err.clone()));
            turn.changed.notify_all();
            return Err(err);
        }
        if receipt
            .recv_timeout(bound.expires_at.saturating_duration_since(Instant::now()))
            .is_err()
        {
            return Err(lock(&turn.state)
                .done
                .as_ref()
                .and_then(|r| r.as_ref().err())
                .cloned()
                .unwrap_or_else(|| {
                    error(
                        ErrorCode::IoError,
                        "ACP prompt was not written",
                        "acp_prompt_unconfirmed",
                    )
                }));
        }
        Ok(TurnAcceptance {
            turn_id,
            status: AcceptanceStatus::Accepted,
        })
    }

    fn active_turn_id(&self, id: &str) -> Option<String> {
        let session = self.0.session(id).ok()?;
        let state = lock(&session.state);
        let turn = state.active.as_ref()?;
        lock(&turn.state).done.is_none().then(|| turn.id.clone())
    }

    fn can_steer(&self) -> bool {
        lock(&self.0.initialize)
            .as_ref()
            .is_some_and(steering_supported)
    }
    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome> {
        self.0.steer_turn(
            request,
            &deadline(rpc_client::default_request_timeout_ms()),
        )
    }
    fn steer_or_resume(
        &self,
        request: &SteerRequest,
        _: bool,
        bound: &TurnDeadline,
    ) -> Result<(SteerPath, SteerOutcome)> {
        let outcome = self.0.steer_turn(request, bound)?;
        let path = if outcome.status == SteerStatus::Accepted {
            SteerPath::Injected
        } else {
            SteerPath::Unsupported
        };
        Ok((path, outcome))
    }

    fn pending_steer_count(&self, _: &str) -> usize {
        0
    }
    fn wait_for_steers(&self, _: &str, _: &TurnDeadline) -> Result<()> {
        Ok(())
    }

    fn subscribe(&self, id: &str) -> Result<Arc<EventQueue<DriverEvent>>> {
        Ok(self.0.session(id)?.queue.clone())
    }

    fn cancel(&self, target: &str) -> Result<()> {
        let candidate = {
            let sessions = lock(&self.0.sessions);
            sessions.iter().find_map(|(id, session)| {
                let turn = lock(&session.state).active.clone()?;
                (target == id || target == turn.id).then(|| (id.clone(), turn))
            })
        };
        let (id, turn) = candidate
            .ok_or_else(|| error(ErrorCode::NotFound, "Unknown ACP turn", "acp_unknown_turn"))?;
        self.0
            .cancel_turn(&id, &turn, &deadline(cancellation_ack_bound_ms()))
    }

    fn turn_usage(&self, turn_id: &str) -> ReportedUsage {
        acp_turn_usage(&self.0, turn_id)
    }
    fn ignored_responses(&self) -> (u64, Option<JsonValue>) {
        self.0.client.ignored_responses()
    }

    fn shutdown(&self, mode: TreeCloseMode, bound: &TurnDeadline) -> Result<TreeCloseResult> {
        let result = self.0.close(mode, bound)?;
        if verified(&result) {
            for session in lock(&self.0.sessions).values() {
                event_queue::close_queue(&session.queue);
            }
        }
        Ok(result)
    }
}

struct TurnGuard<'a> {
    driver: &'a Driver,
    session: &'a Session,
    turn: &'a Turn,
    bound: &'a TurnDeadline,
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.driver.force_close(self.bound);
        }));
        let mut state = lock(&self.turn.state);
        if state.done.is_none() {
            let failure = error(
                ErrorCode::IoError,
                "ACP prompt worker panicked",
                "acp_prompt_failed",
            );
            self.turn.emit(
                self.session,
                DriverEventKind::TurnFailed,
                json!({"message": failure.message}),
            );
            state.done = Some(Err(failure));
        }
        event_queue::close_queue(&self.turn.queue);
        self.turn.changed.notify_all();
    }
}
