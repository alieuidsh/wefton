#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_feature_ports::usage::UsageService;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    pub fn quota_before_turn(
        &self,
        project_id: &str,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        now: std::time::SystemTime,
    ) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> {
        self.handles()
            .quota_before_turn(project_id, actor, pool, ignore_quota, now)
    }

    pub fn status(&self) -> Result<String, WeftonError> {
        let handlers = wefton::n01_commands::handlers();
        let (_, handler) = handlers
            .iter()
            .find(|(group, _)| *group == "status")
            .expect("production status handler is registered");
        let context = GlobalContext {
            data_dir: self.data_dir().to_path_buf(),
            data_source: "harness".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let mut out = Vec::new();
        handler(&["status".to_owned()], &context, &mut out)
            .map(|_| String::from_utf8(out).expect("production status output is UTF-8"))
    }
}
