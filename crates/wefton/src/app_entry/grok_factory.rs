use super::super::native_runtime_router::TransportMaker;
use super::{RuntimeTransportFactory, retained_process};
use std::{collections::BTreeMap, sync::Arc};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::transport::{
    EffortSwitch, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::{
    session_oneshot::{OneShotSessionOptions, open_one_shot_transport},
    xai_grok,
};

pub(super) struct GrokFactory {
    levels: Option<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>>,
    parent: ChildEnvironment,
    manifest: JsonValue,
}

impl GrokFactory {
    pub(super) fn from_catalog(parent: ChildEnvironment) -> Result<Self, WeftonError> {
        let invalid = || {
            error(
                "Invalid Grok catalog / Grok 目錄無效",
                "grok_manifest_invalid",
            )
        };
        let env = wefton_contracts::runtime_start::record(xai_grok::RUNTIME_ID)
            .and_then(|row| row["env_fixes"].as_object())
            .ok_or_else(invalid)?
            .iter()
            .map(|(key, value)| {
                let value = value.as_str().ok_or_else(invalid)?;
                Ok((key.clone(), JsonValue::String(value.to_owned())))
            })
            .collect::<Result<BTreeMap<_, _>, WeftonError>>()?;
        let mut manifest =
            wefton_transports::session_oneshot::manifest_transport(xai_grok::RUNTIME_ID)?;
        if let JsonValue::Object(fields) = &mut manifest {
            fields.insert("env".into(), JsonValue::Object(env));
        }
        Ok(Self {
            parent,
            manifest,
            levels: None,
        })
    }
}

impl GrokFactory {
    pub(crate) fn with_levels(
        mut self,
        levels: Option<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>>,
    ) -> Self {
        self.levels = levels;
        self
    }
}

impl RuntimeTransportFactory for GrokFactory {
    fn runtime_id(&self) -> &str {
        xai_grok::RUNTIME_ID
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(GrokMaker {
            levels: self.levels.clone(),
            parent: self.parent.clone(),
            manifest: self.manifest.clone(),
        })
    }
}

struct GrokMaker {
    levels: Option<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>>,
    parent: ChildEnvironment,
    manifest: JsonValue,
}
impl TransportMaker for GrokMaker {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        // An acp-mode Grok request routes through the single
        // generic ACP factory (`grok agent stdio`); the catalog one-shot
        // mode keeps its existing transport below.
        if wefton_contracts::acp_manifest_facts::generic_acp_mode(
            std::env::consts::OS,
            &request.mode,
        ) {
            return super::GenericAcpFactory::embedded("xai.grok")
                .with_levels(self.levels.clone())
                .maker()
                .make(request);
        }
        let process = retained_process(request).ok_or_else(|| {
            error(
                "Grok opening needs its retained launch process / Grok 開啟需要其保留的啟動程序",
                "grok_retained_binding_required",
            )
        })?;
        let options = OneShotSessionOptions {
            cwd: request.cwd.clone(),
            model: request.model.as_ref().map(|id| id.as_str().to_owned()),
            effort: request.effort.clone(),
            options: BTreeMap::new(),
            placeholders: BTreeMap::new(),
            instructions: None,
            recap: None,
            write: request.write_access == RuntimeWriteAccess::Write,
            conversation: false,
            resume: None,
        };
        Ok(Arc::new(open_one_shot_transport(
            process,
            self.parent.clone(),
            self.manifest.clone(),
            options,
        )?))
    }

    fn effort_switch(&self, new_effort: Option<&str>) -> EffortSwitch {
        // The ACP mode answers through the generic maker it delegates to;
        // one-shot runs never reuse a session, so that answer rules.
        super::GenericAcpFactory::embedded("xai.grok")
            .maker()
            .effort_switch(new_effort)
    }
}

fn error(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}
