use super::*;
fn isolated_test_env(scratch_home: &Path) -> ChildEnvironment {
    let mut env = ChildEnvironment::new();
    if let Ok(path) = std::env::var("PATH") {
        env.insert("PATH".into(), path);
    }
    if let Ok(sys) = std::env::var("SystemRoot") {
        env.insert("SystemRoot".into(), sys);
    }
    let home_str = scratch_home.to_string_lossy().into_owned();
    env.insert("HOME".into(), home_str.clone());
    env.insert("TMPDIR".into(), home_str.clone());
    env.insert("TEMP".into(), home_str.clone());
    env.insert("TMP".into(), home_str);
    env
}

pub(super) struct UnboxedLaunch {
    pub(super) process: Arc<dyn ProcessPort>,
    pub(super) exe: String,
    pub(super) image: String,
    pub(super) env: ChildEnvironment,
    pub(super) home: tempfile::TempDir,
}

pub(super) fn launch_injected_unboxed(
    script: &Path,
    host_image: &Path,
) -> Result<UnboxedLaunch, WeftonError> {
    let home = tempfile::tempdir().map_err(|e| {
        io_err(
            "tier2_temp_dir_failed",
            &format!("tier2 scratch home failed: {e}"),
            &format!("無法建立 Tier-2 隔離家目錄：{e}"),
        )
    })?;
    let env = isolated_test_env(home.path());
    let process: Arc<dyn ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    Ok(UnboxedLaunch {
        process,
        exe: script.to_string_lossy().into_owned(),
        image: host_image.to_string_lossy().into_owned(),
        env,
        home,
    })
}
