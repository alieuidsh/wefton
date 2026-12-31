use std::path::PathBuf;
use std::sync::Arc;

pub(crate) fn provider(data_dir: PathBuf) -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(move || {
        wefton_host_state::host_resources::render_resources(
            &wefton_host_state::host_resources::host_resources(&data_dir),
        )
    })
}
