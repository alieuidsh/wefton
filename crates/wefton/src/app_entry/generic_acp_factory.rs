/// The single generic ACP factory. It serves ACP-mode runtimes
/// (github.copilot, xai.grok and admitted `unverified.*` community ids)
/// through the shared AcpTransport driver; no per-runtime ACP factory
/// may be added.
pub(crate) struct GenericAcpFactory {
    runtime_id: String,
    /// Set for a community runtime: its admitted manifest is read here.
    state: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
    /// Where the effort levels the last probe stored are read.
    levels: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
}

impl GenericAcpFactory {
    pub(crate) fn embedded(runtime_id: &str) -> Self {
        Self {
            runtime_id: runtime_id.to_owned(),
            state: None,
            levels: None,
        }
    }
    /// The same list of levels that planning reads holds at open and turn.
    pub(crate) fn with_levels(
        mut self,
        levels: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
    ) -> Self {
        self.levels = levels;
        self
    }
    pub(crate) fn community(
        runtime_id: String,
        state: Arc<dyn wefton_state_ports::store::StatePorts>,
    ) -> Self {
        Self {
            runtime_id,
            state: Some(state),
            levels: None,
        }
    }
}

struct GenericAcpMaker {
    runtime_id: String,
    state: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
    levels: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
}

/// The admitted community manifest for this runtime, if any: the same
/// checked plan `make()` opens from. Shared by the maker and the
/// `agent set-model` routing so both read the one admission.
fn community_manifest(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    runtime_id: &str,
) -> Option<wefton_transports::acp_manifest::AcpManifest> {
    let root = state.filesystem().bound_data_root().ok()?;
    super::runtime_launch::checked_plan(
        state.as_ref(),
        &root.to_string_lossy(),
        runtime_id,
        std::time::SystemTime::now(),
    )
    .ok()
    .map(|plan| plan.manifest)
}

impl RuntimeTransportFactory for GenericAcpFactory {
    fn runtime_id(&self) -> &str {
        &self.runtime_id
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(GenericAcpMaker {
            runtime_id: self.runtime_id.clone(),
            state: self.state.clone(),
            levels: self.levels.clone(),
        })
    }
}

/// Production rejection records (redacted by the transport
/// before they reach this observer); drained by tests and diagnostics.
pub(crate) static ACP_REJECTION_LOG: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

pub(crate) fn acp_rejection_observer() -> wefton_transports::acp_permission::RejectionObserver {
    Box::new(|rejection| {
        let line = format!(
            "acp_permission_rejected runtime={} kind={} reason={:?} title={}",
            rejection.runtime_id, rejection.kind, rejection.reason, rejection.title
        );
        if let Ok(mut log) = ACP_REJECTION_LOG.lock() {
            // Bounded sink: keep only the most recent records.
            if log.len() >= 128 {
                let excess = log.len() - 127;
                log.drain(..excess);
            }
            log.push(line);
        }
    })
}

/// Drain the bounded ACP rejection records (diagnostics and tests).
pub fn drain_acp_rejections() -> Vec<String> {
    ACP_REJECTION_LOG
        .lock()
        .map(|mut log| std::mem::take(&mut *log))
        .unwrap_or_default()
}

impl TransportMaker for GenericAcpMaker {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        if !wefton_contracts::acp_manifest_facts::generic_acp_mode(
            std::env::consts::OS,
            &request.mode,
        ) {
            return Err(factory_error(
                ErrorCode::Unsupported,
                "ACP mode required / 需要 ACP 模式",
                "acp_mode_required",
            ));
        }
        let process = retained_process(request).ok_or_else(|| {
            factory_error(
                ErrorCode::InvalidInput,
                "ACP opening needs its retained launch process / ACP 開啟需要其保留的啟動程序",
                "acp_retained_binding_required",
            )
        })?;
        let plan = if let Some(state) = &self.state {
            let root = state.filesystem().bound_data_root()?;
            Some(super::runtime_launch::checked_plan(
                state.as_ref(),
                &root.to_string_lossy(),
                &request.runtime_id,
                std::time::SystemTime::now(),
            )?)
        } else {
            None
        };
        let manifest = plan
            .as_ref()
            .map(|p| p.manifest.clone())
            .or_else(|| wefton_transports::acp_manifest::manifest_for(&request.runtime_id))
            .ok_or_else(|| {
                factory_error(
                    ErrorCode::Unsupported,
                    "No ACP manifest for this runtime / 此 runtime 沒有 ACP manifest",
                    "acp_manifest_missing",
                )
            })?;
        let normalized;
        let request = match request.model.as_deref().and_then(|name| {
            wefton_contracts::acp_live_facts::split_model_setting_choice(
                &request.runtime_id,
                name,
                &[],
            )
        }) {
            Some((_, eff)) if request.effort.as_ref().is_some_and(|told| *told != eff) => {
                return Err(factory_error(
                    ErrorCode::InvalidInput,
                    "Model suffix conflicts with effort / 模型名稱中的強度與 --effort 衝突",
                    "invalid_effort",
                ));
            }
            Some((base, eff)) => {
                let mut cloned = request.clone();
                cloned.model = wefton_contracts::wire_model::WireModelId::resolve(
                    &request.runtime_id,
                    &[],
                    Some(&base),
                );
                if cloned.effort.is_none() {
                    cloned.effort = Some(eff);
                }
                normalized = cloned;
                &normalized
            }
            None => request,
        };
        let manifest = match self.levels.as_ref().or(self.state.as_ref()) {
            Some(state) => super::live_efforts::with_stored_efforts(
                state.as_ref(),
                manifest,
                request.model.as_deref(),
            ),
            None => manifest,
        };
        if let Some(reason) = wefton_transports::acp_manifest::acp_launch_refusal(&manifest) {
            return Err(factory_error(
                ErrorCode::Unsupported,
                "ACP login mode runs outside isolation / ACP 登入模式在隔離外執行",
                reason,
            ));
        }
        wefton_transports::acp_driver::open_manifest_transport(
            process,
            request,
            manifest,
            plan.map(|p| p.launch),
            acp_rejection_observer(),
        )
        .map(|t| Arc::new(t) as Arc<dyn TransportPort>)
    }

    fn effort_switch(&self, new_effort: Option<&str>) -> EffortSwitch {
        // The same manifest make() opens from decides, through the one
        // helper: resume and the effort form together, for this new effort.
        let manifest = match &self.state {
            None => wefton_transports::acp_manifest::manifest_for(&self.runtime_id),
            Some(state) => community_manifest(state, &self.runtime_id)
                .or_else(|| wefton_transports::acp_manifest::manifest_for(&self.runtime_id)),
        };
        manifest
            .map(|manifest| wefton_transports::acp_manifest::effort_switch(&manifest, new_effort))
            .unwrap_or(EffortSwitch::Unknown)
    }
}
