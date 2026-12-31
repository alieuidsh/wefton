//! Model discovery runs the vendor program on the host
//! with an empty throw-away home, never the person's. Filesystem
//! assertions live here: the orchestration layer they serve must stay
//! pure.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::WeftonError;
use wefton_models::models_sync_exec::{
    DiscoveryCapture, DiscoveryCaptureOutcome, DiscoveryCaptureRequest, execute,
};

struct NeverSpawned;

impl ProcessPort for NeverSpawned {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        panic!("capture runs nothing itself")
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("capture runs nothing itself")
    }

    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        panic!("capture runs nothing itself")
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("capture runs nothing itself")
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("capture runs nothing itself")
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("capture runs nothing itself")
    }
}

struct RecordingCapture {
    seen: Mutex<Option<ChildEnvironment>>,
}

impl DiscoveryCapture for RecordingCapture {
    fn capture(
        &self,
        request: &DiscoveryCaptureRequest<'_>,
    ) -> Result<DiscoveryCaptureOutcome, WeftonError> {
        *self.seen.lock().unwrap() = Some(request.exact_env.clone());
        Ok(DiscoveryCaptureOutcome::Exited {
            exit_code: Some(0),
            stdout: "m\n".into(),
            stderr_tail: String::new(),
        })
    }
}

struct Scratch {
    path: std::path::PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "wefton-discovery-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Models discovery runs the vendor program on the host: it must see
/// an empty throw-away home, never the person's (setup made
/// `~/.gemini` with the person's HOME).
#[test]
fn discovery_runs_the_vendor_program_with_a_throwaway_home() {
    let data = Scratch::new("home");
    let person = data.path.join("person-home");
    std::fs::create_dir_all(&person).unwrap();
    let mut parent = BTreeMap::new();
    parent.insert("HOME".into(), person.to_string_lossy().into_owned());
    parent.insert("PATH".into(), "/usr/bin:/bin".into());
    parent.insert(
        "CODEX_HOME".into(),
        person.join(".codex").to_string_lossy().into_owned(),
    );
    parent.insert(
        "XDG_CONFIG_HOME".into(),
        person.join(".config").to_string_lossy().into_owned(),
    );
    struct StillClock;
    impl wefton_execution_ports::clock::ClockPort for StillClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH
        }
        fn sleep(&self, _ms: u64) {}
        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            panic!("discovery runs no clock")
        }
    }
    let capture = std::sync::Arc::new(RecordingCapture {
        seen: Mutex::new(None),
    });
    let executor = wefton_models::models_sync_exec::DiscoveryExecutor {
        clock: std::sync::Arc::new(StillClock),
        process: std::sync::Arc::new(NeverSpawned),
        capture: capture.clone(),
        environment: parent,
        cwd: data.path.clone(),
        data_dir: data.path.clone(),
        acp_session: None,
    };
    for runtime in ["google.agy", "openai.codex", "meta.muse"] {
        let out = execute(&executor, runtime, "/bin/true", &[], Duration::from_secs(5)).unwrap();
        assert_eq!(out, "m\n");
        let seen = capture.seen.lock().unwrap().clone().unwrap();
        let home = seen.get("HOME").expect("HOME is set");
        assert_ne!(home, &person.to_string_lossy().into_owned());
        assert!(
            Path::new(home).starts_with(data.path.join("tmp")),
            "HOME {home} is a throwaway under the data dir"
        );
        // The same table as every host start: the XDG bases below
        // the throw-away home, the person's folder variables gone.
        for (name, below) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            assert_eq!(
                seen.get(name).map(String::as_str),
                Some(Path::new(home).join(below).to_str().unwrap()),
                "{runtime}: {name} is below the throwaway home"
            );
        }
        for name in [
            "CODEX_HOME",
            "GROK_HOME",
            "COPILOT_HOME",
            "GEMINI_HOME",
            "CURSOR_CONFIG_DIR",
            "XDG_RUNTIME_DIR",
            "PI_CODING_AGENT_DIR",
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
        ] {
            assert!(!seen.contains_key(name), "{runtime}: {name} is gone");
        }
        for (name, value) in seen.iter() {
            assert!(
                !value.contains(&person.to_string_lossy().into_owned()),
                "{runtime}: {name} still names the person's home: {value}"
            );
        }
    }
    drop(capture);
    // The throw-away homes are removed with their parent when the
    // parent holds nothing else (a dry run writes nothing at all).
    let tmp = data.path.join("tmp");
    if tmp.is_dir() {
        let left: Vec<_> = std::fs::read_dir(&tmp).unwrap().collect();
        assert!(left.is_empty(), "throwaway homes are removed");
    }
    assert!(
        std::fs::read_dir(&person).unwrap().next().is_none(),
        "the person's home is untouched"
    );
}
